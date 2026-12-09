//! Selector matching, cascade, `var()`, `style=""`, `@media` and computed values
//! (phase-2 design §4, §14 row C).

use resincore_css::{
    BorderStyle, ComputedStyle, CssErrorKind, CssLimits, Display, Float, FontFamily, Length,
    LineHeight, Origin, PX, Position, Rgba, StyleEngine, Styles, TextAlign, TextDecorationLine,
    Viewport, WhiteSpace, parse_stylesheet,
};
use resincore_dom::{Document, NodeId};
use resincore_html::{ParseOptions, parse_str};

fn doc(html: &str) -> Document {
    parse_str(html, &ParseOptions::default()).document
}

fn style_with(html: &str, css: &str, viewport: Viewport) -> (Document, Styles) {
    let d = doc(html);
    let mut engine = StyleEngine::new(viewport);
    let (sheet, _) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
    engine.add_sheet(sheet);
    let styles = engine.style_document(&d);
    (d, styles)
}

fn style(html: &str, css: &str) -> (Document, Styles) {
    style_with(html, css, Viewport::from_px(800, 600))
}

fn by_id(d: &Document, id: &str) -> NodeId {
    let root = d.get(d.root()).unwrap();
    root.descendants()
        .find(|n| n.is_element() && n.attr(resincore_common::atoms::ID) == Some(id))
        .unwrap_or_else(|| panic!("no element #{id}"))
        .id()
}

fn get<'a>(d: &Document, s: &'a Styles, id: &str) -> &'a ComputedStyle {
    s.get(by_id(d, id))
        .unwrap_or_else(|| panic!("#{id} has no style"))
}

const MARK: Rgba = Rgba::new(1, 2, 3, 255);

/// Ids of elements matched by `sel` (marked with the non-inherited `min-width: 7px`).
fn matched(html: &str, sel: &str) -> Vec<String> {
    let (d, s) = style(html, &format!("{sel} {{ min-width: 7px }}"));
    let root = d.get(d.root()).unwrap();
    root.descendants()
        .filter(|n| n.is_element())
        .filter(|n| {
            s.get(n.id())
                .is_some_and(|c| c.min_width == Length::Px(7 * PX))
        })
        .filter_map(|n| n.attr(resincore_common::atoms::ID).map(str::to_string))
        .collect()
}

const TREE: &str = r#"<!DOCTYPE html><html><body>
<div id=a class="x y" title="hello world" lang="th-TH" data-v="abc-def">
  <p id=b class=x>one</p>
  <p id=c>two</p>
  <span id=d class=y></span>
  <p id=e><em id=f>three</em></p>
  <a id=g href="/x">link</a>
  <a id=h>no href</a>
  <input id=i type=checkbox checked disabled>
  <input id=j required>
  <ul id=k><li id=l>1</li><li id=m>2</li><li id=n>3</li><li id=o>4</li><li id=p>5</li></ul>
</div>
</body></html>"#;

#[test]
fn selectors_level_3() {
    let cases: &[(&str, &[&str])] = &[
        ("p", &["b", "c", "e"]),
        ("*#a", &["a"]),
        (".x", &["a", "b"]),
        (".x.y", &["a"]),
        ("#a > p", &["b", "c", "e"]),
        ("#a em", &["f"]),
        ("#b + p", &["c"]),
        ("#b ~ p", &["c", "e"]),
        ("#b ~ *", &["c", "d", "e", "g", "h", "i", "j", "k"]),
        ("[title]", &["a"]),
        ("[title=\"hello world\"]", &["a"]),
        ("[title~=world]", &["a"]),
        ("[lang|=th]", &["a"]),
        ("[data-v^=abc]", &["a"]),
        ("[data-v$=def]", &["a"]),
        ("[data-v*=c-d]", &["a"]),
        ("[title=HELLO\\ WORLD i]", &["a"]),
        ("[title=HELLO\\ WORLD]", &[]),
        ("li:first-child", &["l"]),
        ("li:last-child", &["p"]),
        ("li:nth-child(2n+1)", &["l", "n", "p"]),
        ("li:nth-child(even)", &["m", "o"]),
        ("li:nth-last-child(2)", &["o"]),
        ("p:nth-of-type(2)", &["c"]),
        ("p:last-of-type", &["e"]),
        ("span:only-of-type", &["d"]),
        ("em:only-child", &["f"]),
        ("span:empty", &["d"]),
        ("a:link", &["g"]),
        ("a:any-link", &["g"]),
        ("a:visited", &[]),
        ("a:hover", &[]),
        ("input:checked", &["i"]),
        ("input:disabled", &["i"]),
        ("input:enabled", &["j"]),
        ("input:required", &["j"]),
        ("input:optional", &["i"]),
        (":root", &[]),
        ("div:lang(th)", &["a"]),
        ("p:lang(th)", &["b", "c", "e"]),
        ("p:not(.x)", &["c", "e"]),
        ("p:not(.x, #c)", &["e"]),
        (":is(#b, #d)", &["b", "d"]),
        (":where(#b, #d)", &["b", "d"]),
        (":is(#b, :hover, 1bad)", &["b"]),
        ("#a :is(p, span) + :is(span)", &["d"]),
        ("p::before", &[]),
        ("p:before", &[]),
        (":is(::before, #b)", &["b"]),
        ("*|p#b", &["b"]),
        ("P#B", &[]),
        ("P#b", &["b"]),
    ];
    for (sel, want) in cases {
        let got = matched(TREE, sel);
        assert_eq!(got, *want, "selector {sel:?}");
    }
}

#[test]
fn invalid_selectors_drop_the_rule() {
    for sel in [
        ":not(1bad)",
        "p:unknown",
        "p >",
        "p, 1bad",
        ":nth-child(x)",
        "a::before b",
        "a:after > b",
        ":not(::before)",
        "p::bogus",
    ] {
        let (_, errs) = parse_stylesheet(
            &format!("{sel} {{ color: red }}"),
            Origin::Author,
            &CssLimits::default(),
        );
        assert!(
            errs.iter().any(|e| e.kind == CssErrorKind::InvalidSelector),
            "{sel:?}: {errs:?}"
        );
        assert!(matched(TREE, sel).is_empty(), "{sel:?}");
    }
}

#[test]
fn root_and_quirks_case_sensitivity() {
    let (d, s) = style("<html id=r><body id=b>", ":root { color: rgb(1,2,3) }");
    assert_eq!(get(&d, &s, "r").color, MARK);
    // Quirks mode (no doctype): class and id are ASCII case-insensitive.
    let (d, s) = style("<p id=X class=Foo>", ".foo, #x { color: rgb(1,2,3) }");
    assert_eq!(get(&d, &s, "X").color, MARK);
    let (d, s) = style(
        "<!DOCTYPE html><p id=X class=Foo>",
        ".foo, #x { color: rgb(1,2,3) }",
    );
    assert_ne!(get(&d, &s, "X").color, MARK);
}

#[test]
fn cascade_origin_specificity_order_important() {
    let html =
        r#"<!DOCTYPE html><p id=p class=c style="color: rgb(0, 0, 9)">x</p><p id=q class=c>y</p>"#;
    // Later wins at equal specificity.
    let (d, s) = style(html, ".c { color: rgb(0,0,1) } .c { color: rgb(0,0,2) }");
    assert_eq!(get(&d, &s, "q").color, Rgba::new(0, 0, 2, 255));
    // Higher specificity wins regardless of order.
    let (d, s) = style(html, "#q { color: rgb(0,0,1) } .c { color: rgb(0,0,2) }");
    assert_eq!(get(&d, &s, "q").color, Rgba::new(0, 0, 1, 255));
    // :where() has zero specificity; :is() takes its most specific argument.
    let (d, s) = style(
        html,
        ":is(#q, p) { color: rgb(0,0,1) } p#q { color: rgb(0,0,2) }",
    );
    assert_eq!(get(&d, &s, "q").color, Rgba::new(0, 0, 2, 255));
    let (d, s) = style(
        html,
        "p.c { color: rgb(0,0,1) } :where(#q) { color: rgb(0,0,2) }",
    );
    assert_eq!(get(&d, &s, "q").color, Rgba::new(0, 0, 1, 255));
    // style="" beats any selector; !important beats style="".
    let (d, s) = style(html, "#p#p#p { color: rgb(0,0,1) }");
    assert_eq!(get(&d, &s, "p").color, Rgba::new(0, 0, 9, 255));
    let (d, s) = style(html, "p { color: rgb(0,0,1) !important }");
    assert_eq!(get(&d, &s, "p").color, Rgba::new(0, 0, 1, 255));
    // !important beats a more specific normal declaration.
    let (d, s) = style(
        html,
        ".c { color: rgb(0,0,1) !important } #q { color: rgb(0,0,2) }",
    );
    assert_eq!(get(&d, &s, "q").color, Rgba::new(0, 0, 1, 255));
    // Author normal beats UA normal (`p { margin: 1em 0 }` in the UA sheet).
    let (d, s) = style(html, "p { margin-top: 3px }");
    assert_eq!(get(&d, &s, "q").margin.top, Length::Px(3 * PX));
    assert_eq!(get(&d, &s, "q").margin.bottom, Length::Px(16 * PX));
}

#[test]
fn inline_important_vs_author_important() {
    let html = r#"<!DOCTYPE html><p id=p style="color: rgb(0,0,9) !important">x</p>"#;
    let (d, s) = style(html, "#p { color: rgb(0,0,1) !important }");
    assert_eq!(get(&d, &s, "p").color, Rgba::new(0, 0, 9, 255));
}

#[test]
fn ua_important_beats_author_important() {
    // A user-agent-origin sheet added to the engine: its !important wins over author's.
    let d = doc("<!DOCTYPE html><p id=p>x</p>");
    let mut e = StyleEngine::new(Viewport::from_px(800, 600));
    let l = CssLimits::default();
    e.add_sheet(parse_stylesheet("p { color: rgb(0,0,1) !important }", Origin::UserAgent, &l).0);
    e.add_sheet(parse_stylesheet("p { color: rgb(0,0,2) !important }", Origin::Author, &l).0);
    let s = e.style_document(&d);
    assert_eq!(get(&d, &s, "p").color, Rgba::new(0, 0, 1, 255));
}

#[test]
fn inherit_initial_unset() {
    let html = r#"<!DOCTYPE html><div id=a><p id=b><span id=c>x</span></p></div>"#;
    let css = "#a { color: rgb(0,0,5); border: 3px solid; padding: 4px; text-align: center }
               #b { color: initial; padding: inherit; text-align: unset; border-top-width: unset }
               #c { color: unset; border-style: inherit; padding: unset }";
    let (d, s) = style(html, css);
    let a = get(&d, &s, "a");
    let b = get(&d, &s, "b");
    let c = get(&d, &s, "c");
    assert_eq!(a.color, Rgba::new(0, 0, 5, 255));
    // border-color defaults to currentcolor.
    assert_eq!(a.border_color.top, Rgba::new(0, 0, 5, 255));
    assert_eq!(a.border_width.left, 3 * PX);
    assert_eq!(b.color, Rgba::BLACK);
    assert_eq!(b.padding.left, Length::Px(4 * PX));
    assert_eq!(b.text_align, TextAlign::Center);
    // border-top-width: unset → initial (medium), but style is none → used width 0.
    assert_eq!(b.border_width.top, 0);
    assert_eq!(c.color, Rgba::BLACK);
    assert_eq!(c.border_style.top, BorderStyle::None);
    assert_eq!(c.padding.left, Length::Px(0));
}

#[test]
fn shorthands_and_values() {
    let html = r#"<!DOCTYPE html><div id=a>x</div>"#;
    let css = "#a { margin: 1px 2px 3px; padding: 1em; border: thin dashed red;
                    font: italic bold 20px/1.5 Georgia, \"Times New Roman\", serif;
                    background: url(x.png) #00ff00; text-decoration: underline overline;
                    width: 50%; max-width: none; position: absolute; float: left; display: inline;
                    white-space: pre-wrap; list-style: square inside }";
    let (d, s) = style(html, css);
    let a = get(&d, &s, "a");
    assert_eq!(a.margin.top, Length::Px(PX));
    assert_eq!(a.margin.right, Length::Px(2 * PX));
    assert_eq!(a.margin.bottom, Length::Px(3 * PX));
    assert_eq!(a.margin.left, Length::Px(2 * PX));
    assert_eq!(a.font_size, 20 * PX);
    assert_eq!(a.padding.top, Length::Px(20 * PX));
    assert_eq!(a.border_width.top, PX);
    assert_eq!(a.border_style.top, BorderStyle::Dashed);
    assert_eq!(a.border_color.top, Rgba::new(255, 0, 0, 255));
    assert_eq!(a.font_weight, 700);
    assert_eq!(
        a.line_height,
        LineHeight::Number(3 * LineHeight::NUMBER_SCALE / 2)
    );
    assert_eq!(
        &a.font_family[..],
        &[
            FontFamily::Named("Georgia".into()),
            FontFamily::Named("Times New Roman".into()),
            FontFamily::Serif
        ]
    );
    assert_eq!(a.background_color, Rgba::new(0, 255, 0, 255));
    assert!(
        a.text_decoration_line
            .contains(TextDecorationLine::UNDERLINE)
    );
    assert!(
        a.text_decoration_line
            .contains(TextDecorationLine::OVERLINE)
    );
    assert_eq!(a.width, Length::Percent(50 * 64));
    assert_eq!(a.max_width, Length::Auto);
    // Absolutely positioned: float computes to none, display is blockified.
    assert_eq!(a.position, Position::Absolute);
    assert_eq!(a.float, Float::None);
    assert_eq!(a.display, Display::Block);
    assert_eq!(a.white_space, WhiteSpace::PreWrap);
}

#[test]
fn lengths_are_fixed_point_and_relative_units_resolve() {
    let html =
        r#"<!DOCTYPE html><html style="font-size: 10px"><body><div id=a><p id=b>x</p></div>"#;
    let css =
        "#a { font-size: 2em; width: 1.5px; height: 10vw; margin-left: 1rem; margin-right: 1in }
               #b { font-size: 50%; padding-left: 2ex; text-indent: 12pt }";
    let (d, s) = style_with(html, css, Viewport::from_px(1000, 500));
    let a = get(&d, &s, "a");
    let b = get(&d, &s, "b");
    assert_eq!(a.font_size, 20 * PX);
    assert_eq!(a.width, Length::Px(96)); // 1.5 px = 96/64
    assert_eq!(a.height, Length::Px(100 * PX));
    assert_eq!(a.margin.left, Length::Px(10 * PX));
    assert_eq!(a.margin.right, Length::Px(96 * PX));
    assert_eq!(b.font_size, 10 * PX);
    assert_eq!(b.padding.left, Length::Px(10 * PX));
    assert_eq!(b.text_indent, Length::Px(16 * PX));
}

#[test]
fn number_line_height_truncates_to_layout_units() {
    // Used values truncated to 1/64 px like Chrome's: 16px * 1.62 = 25.92 px -> 1658/64,
    // 15.2px (973/64) * 1.62 -> 1576/64, 20px * 1.2 = 24 px exactly, 27.2px * 1.1 -> 1915/64.
    let html = r#"<!DOCTYPE html><body><p id=a>x</p><p id=b>x</p><p id=c>x</p><p id=d>x</p>"#;
    let css = "#a { font-size: 16px; line-height: 1.62 }
               #b { font-size: 15.2px; line-height: 1.62 }
               #c { font-size: 20px; line-height: 1.2 }
               #d { font-size: 27.2px; line-height: 1.1 }";
    let (d, s) = style(html, css);
    assert_eq!(get(&d, &s, "a").line_height_px(0), 1658);
    assert_eq!(get(&d, &s, "b").line_height_px(0), 1576);
    assert_eq!(get(&d, &s, "c").line_height_px(0), 24 * PX);
    assert_eq!(get(&d, &s, "d").line_height_px(0), 1915);
}

#[test]
fn style_attribute() {
    let html = r#"<!DOCTYPE html><p id=a style="color: rgb(1,2,3); margin: 0 !important; bogus: 1; width: 10px">x</p><p id=b style="} ;; color: rgb(1,2,3)">y</p><p id=c style="{ ;; color: rgb(1,2,3)">z</p>"#;
    let (d, s) = style(html, "p { margin: 9px !important; width: 1px }");
    let a = get(&d, &s, "a");
    assert_eq!(a.color, MARK);
    assert_eq!(a.width, Length::Px(10 * PX));
    // Author !important beats inline normal, but inline !important beats author !important.
    assert_eq!(a.margin.top, Length::Px(0));
    let b = get(&d, &s, "b");
    assert_eq!(b.color, MARK);
    // `{` opens a block that swallows the rest of the attribute.
    assert_ne!(get(&d, &s, "c").color, MARK);
}

#[test]
fn media_queries() {
    let html = r#"<!DOCTYPE html><p id=a>x</p>"#;
    let css = "@media screen and (min-width: 600px) { #a { width: 1px } }
               @media (max-width: 599px) { #a { width: 2px } }
               @media print { #a { color: rgb(1,2,3) } }
               @media not print { #a { height: 3px } }
               @media (width >= 900px) { #a { padding-left: 4px } }
               @media screen { @media (orientation: landscape) { #a { margin-left: 5px } } }
               @media (unknown-feature) { #a { margin-right: 6px } }";
    let (d, s) = style_with(html, css, Viewport::from_px(800, 600));
    let a = get(&d, &s, "a");
    assert_eq!(a.width, Length::Px(PX));
    assert_ne!(a.color, MARK);
    assert_eq!(a.height, Length::Px(3 * PX));
    assert_eq!(a.padding.left, Length::Px(0));
    assert_eq!(a.margin.left, Length::Px(5 * PX));
    assert_eq!(a.margin.right, Length::Px(0));
    let (d, s) = style_with(html, css, Viewport::from_px(400, 600));
    let a = get(&d, &s, "a");
    assert_eq!(a.width, Length::Px(2 * PX));
    assert_eq!(a.margin.left, Length::Px(0));
    let (d, s) = style_with(html, css, Viewport::from_px(1000, 600));
    assert_eq!(get(&d, &s, "a").padding.left, Length::Px(4 * PX));
}

#[test]
fn custom_properties_and_var() {
    let html = r#"<!DOCTYPE html><div id=a><p id=b>x</p><p id=c style="--w: 7px">y</p></div>"#;
    let css = ":root { --main: rgb(1, 2, 3); --w: 2px; --pad: var(--w) var(--w) }
               #a { color: var(--main); width: var(--w) }
               #b { padding: var(--pad); margin-left: var(--missing, 11px);
                    margin-right: var(--missing); border-left-width: var(--x, var(--y, 3px)) ;
                    border-left-style: solid }
               #c { width: calc(1px) ; height: var(--w) }
               #a { --cycle1: var(--cycle2); --cycle2: var(--cycle1); margin-top: var(--cycle1, 8px);
                    margin-bottom: var(--cycle2) }";
    let (d, s) = style(html, css);
    let a = get(&d, &s, "a");
    assert_eq!(a.color, MARK);
    assert_eq!(a.width, Length::Px(2 * PX));
    // Cycles make the properties guaranteed-invalid: the fallback is used, or `unset`.
    assert_eq!(a.margin.top, Length::Px(8 * PX));
    assert_eq!(a.margin.bottom, Length::Px(0));
    let b = get(&d, &s, "b");
    assert_eq!(b.color, MARK, "inherited");
    assert_eq!(b.padding.top, Length::Px(2 * PX));
    assert_eq!(b.padding.left, Length::Px(2 * PX));
    assert_eq!(b.margin.left, Length::Px(11 * PX));
    // Invalid at computed-value time → unset (margin is not inherited → 0... UA margin is lost).
    assert_eq!(b.margin.right, Length::Px(0));
    assert_eq!(b.border_width.left, 3 * PX);
    let c = get(&d, &s, "c");
    assert_eq!(c.height, Length::Px(7 * PX));
}

#[test]
fn var_inside_shorthand_reparses_after_substitution() {
    let html = r#"<!DOCTYPE html><p id=a>x</p>"#;
    let css = "#a { --b: 2px dotted; border: var(--b) rgb(1,2,3); font: var(--f, 12px serif) }";
    let (d, s) = style(html, css);
    let a = get(&d, &s, "a");
    assert_eq!(a.border_width.bottom, 2 * PX);
    assert_eq!(a.border_style.left, BorderStyle::Dotted);
    assert_eq!(a.border_color.right, MARK);
    assert_eq!(a.font_size, 12 * PX);
    assert_eq!(&a.font_family[..], &[FontFamily::Serif]);
}

/// Within one block, a later longhand overrides the matching part of an earlier shorthand
/// that holds `var()` (a pending-substitution value), and the other way round
/// (css-variables-1 §3.1; css-cascade-4 §6.4).
#[test]
fn var_shorthand_and_longhand_order() {
    let html = r#"<!DOCTYPE html><p id=a>x</p><p id=b>x</p><p id=c>x</p><p id=d>x</p>
        <p id=e class=e>x</p><p id=f class=f>x</p><p id=g>x</p>"#;
    let css = ":root { --line: rgb(9,9,9); --copper: rgb(1,2,3); --radius: 4px; --m: 2px;
                       --bg: rgb(5,5,5) }
        #a { border: 1px solid var(--line); border-left: 3px solid var(--copper);
             border-radius: var(--radius) }
        #b { margin: var(--m); margin-left: 4px }
        #c { background: var(--bg); background-color: rgb(1,2,3) }
        #d { margin-left: var(--m); margin: 6px }
        .e { border-left: 3px solid var(--copper) }
        #e { border: 1px solid var(--line) }
        #f { border-left: 3px solid var(--copper) }
        .f { border: 1px solid var(--line) }
        #g { border: 1px solid rgb(9,9,9); border-left: 3px solid var(--copper) }";
    let (d, s) = style(html, css);
    let line = Rgba::new(9, 9, 9, 255);
    for id in ["a", "f", "g"] {
        let x = get(&d, &s, id);
        assert_eq!(x.border_width.left, 3 * PX, "#{id}");
        assert_eq!(x.border_color.left, MARK, "#{id}");
        assert_eq!(x.border_width.top, PX, "#{id}");
        assert_eq!(x.border_color.top, line, "#{id}");
    }
    assert_eq!(get(&d, &s, "a").border_radius[0][0], Length::Px(4 * PX));
    let b = get(&d, &s, "b");
    assert_eq!(b.margin.left, Length::Px(4 * PX));
    assert_eq!(b.margin.top, Length::Px(2 * PX));
    assert_eq!(get(&d, &s, "c").background_color, MARK);
    let dd = get(&d, &s, "d");
    assert_eq!(dd.margin.left, Length::Px(6 * PX));
    // Higher specificity wins whatever the order.
    let e = get(&d, &s, "e");
    assert_eq!(e.border_width.left, PX);
    assert_eq!(e.border_color.left, line);
}

#[test]
fn var_limits() {
    // Exponential expansion is capped by max_var_result_bytes; never hangs or panics.
    let mut css = String::from(":root { --v0: xxxxxxxxxxxxxxxx;");
    for i in 1..40 {
        css.push_str(&format!(" --v{i}: var(--v{0}) var(--v{0});", i - 1));
    }
    css.push_str("} p { width: var(--v39) }");
    let (d, s) = style("<!DOCTYPE html><p id=a>x</p>", &css);
    assert_eq!(get(&d, &s, "a").width, Length::Auto);
}

#[test]
fn ua_sheet_basics() {
    let html = r#"<!DOCTYPE html><html><head><title>t</title></head><body>
        <h1 id=h1>h</h1><p id=p>p</p><a id=a href=x>a</a><b id=b>b</b><ul id=ul><li id=li>l</li></ul>
        <div id=hidden hidden>no</div><pre id=pre>x</pre><span id=s>s</span><table id=t></table>
        <ul><li><ul id=ul2><li>x</li></ul></li></ul></body></html>"#;
    let (d, s) = style(html, "");
    let body = d
        .get(d.root())
        .unwrap()
        .descendants()
        .find(|n| n.local_name() == "body")
        .unwrap()
        .id();
    assert_eq!(s.get(body).unwrap().margin.top, Length::Px(8 * PX));
    assert_eq!(get(&d, &s, "h1").font_size, 32 * PX);
    assert_eq!(get(&d, &s, "h1").font_weight, 700);
    assert_eq!(get(&d, &s, "h1").display, Display::Block);
    assert_eq!(get(&d, &s, "p").margin.top, Length::Px(16 * PX));
    assert_eq!(get(&d, &s, "a").color, Rgba::new(0, 0, 0xEE, 255));
    assert!(
        get(&d, &s, "a")
            .text_decoration_line
            .contains(TextDecorationLine::UNDERLINE)
    );
    assert_eq!(get(&d, &s, "b").font_weight, 700);
    assert_eq!(get(&d, &s, "li").display, Display::ListItem);
    assert_eq!(get(&d, &s, "ul").padding.left, Length::Px(40 * PX));
    assert_eq!(get(&d, &s, "hidden").display, Display::None);
    assert_eq!(get(&d, &s, "pre").white_space, WhiteSpace::Pre);
    assert_eq!(
        &get(&d, &s, "pre").font_family[..],
        &[FontFamily::Monospace]
    );
    assert_eq!(get(&d, &s, "s").display, Display::Inline);
    assert_eq!(get(&d, &s, "t").display, Display::Block);
    assert_eq!(get(&d, &s, "ul2").margin.top, Length::Px(0));
    let head = d
        .get(d.root())
        .unwrap()
        .descendants()
        .find(|n| n.local_name() == "head")
        .unwrap()
        .id();
    assert_eq!(s.get(head).unwrap().display, Display::None);
}

#[test]
fn text_nodes_share_the_parent_style() {
    let (d, s) = style(
        "<!DOCTYPE html><p id=a>text</p>",
        "#a { color: rgb(1,2,3) }",
    );
    let p = d.get(by_id(&d, "a")).unwrap();
    let t = p.first_child().unwrap();
    assert_eq!(s.style_id(t.id()), s.style_id(p.id()));
    assert_eq!(s.get(t.id()).unwrap().color, MARK);
}

#[test]
fn equal_styles_share_one_group() {
    let mut html = String::from("<!DOCTYPE html><ul>");
    for i in 0..1000 {
        html.push_str(&format!("<li class=c{}>item</li>", i % 3));
    }
    let (d, s) = style(&html, ".c1 { color: red }");
    let _ = d;
    // html, head, body, ul, li (two kinds).
    assert!(s.group_count() <= 8, "{}", s.group_count());
    assert!(s.element_count() >= 1000);
    assert!(s.groups_per_element() < 0.01);
}

#[test]
fn ten_thousand_deep_dom_does_not_overflow() {
    // Run on a small stack: style_document and dropping its results must not recurse.
    let t = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut d = Document::new();
            let div = d.intern("div").unwrap();
            let html_name = d.intern("html").unwrap();
            let html = d.create_element(resincore_dom::Namespace::Html, html_name).unwrap();
            d.append_child(d.root(), html).unwrap();
            let mut parent = html;
            for _ in 0..10_000 {
                let e = d.create_element(resincore_dom::Namespace::Html, div).unwrap();
                d.append_child(parent, e).unwrap();
                parent = e;
            }
            let t = d.create_text("deep").unwrap();
            d.append_child(parent, t).unwrap();
            let mut engine = StyleEngine::new(Viewport::from_px(800, 600));
            let (sheet, _) = parse_stylesheet(
                "div div div { --x: 1px; padding-left: var(--x) } div:nth-child(1) > div { color: red }",
                Origin::Author,
                &CssLimits::default(),
            );
            engine.add_sheet(sheet);
            let styles = engine.style_document(&d);
            assert_eq!(styles.element_count(), 10_001);
            assert_eq!(styles.get(t).unwrap().padding.left, Length::Px(PX));
            drop(styles);
            drop(d);
        })
        .unwrap();
    t.join().expect("styling a 10,000-deep DOM failed");
}

#[test]
fn deep_css_nesting_does_not_overflow() {
    let t = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let l = CssLimits::default();
            // Too deep for `:not()` (not forgiving): the rule is dropped.
            let deep = format!("{}p{}", ":not(".repeat(100_000), ")".repeat(100_000));
            let (s, errs) =
                parse_stylesheet(&format!("{deep} {{ color: red }}"), Origin::Author, &l);
            assert_eq!(s.rule_count(), 0);
            assert!(!errs.is_empty());
            // `:is()` is forgiving: the too-deep argument is dropped and `:is()` matches nothing.
            let deep = format!("{}p{}", ":is(".repeat(100_000), ")".repeat(100_000));
            let (s, _) = parse_stylesheet(&format!("{deep} {{ color: red }}"), Origin::Author, &l);
            let mut e = StyleEngine::new(Viewport::from_px(800, 600));
            e.add_sheet(s);
            let d = doc("<!DOCTYPE html><p id=p>x</p>");
            let st = e.style_document(&d);
            assert_ne!(get(&d, &st, "p").color, Rgba::new(255, 0, 0, 255));
            let blocks = format!("p {{ color: {} }}", "(".repeat(200_000));
            let _ = parse_stylesheet(&blocks, Origin::Author, &l);
            let media = format!("{} p {{ color: red }}", "@media screen {".repeat(50_000));
            let _ = parse_stylesheet(&media, Origin::Author, &l);
            let not = format!("{}p{}", ":not(".repeat(20), ")".repeat(20));
            let (s, _) = parse_stylesheet(&format!("{not} {{ color: red }}"), Origin::Author, &l);
            assert_eq!(s.rule_count(), 1);
        })
        .unwrap();
    t.join().expect("deep CSS nesting failed");
}

/// Nested `:is()` lists with descendant combinators are memoized per element; without that
/// this case re-walks ancestors exponentially and never finishes.
#[test]
fn nested_is_with_descendants_is_polynomial() {
    let mut d = Document::new();
    let b = d.intern("b").unwrap();
    let mut parent = d.root();
    let mut last = parent;
    for _ in 0..200 {
        let e = d.create_element(resincore_dom::Namespace::Html, b).unwrap();
        d.append_child(parent, e).unwrap();
        parent = e;
        last = e;
    }
    let mut sel = String::from("x");
    for _ in 0..30 {
        sel = format!(":is({sel} b)");
    }
    let mut e = StyleEngine::new(Viewport::from_px(800, 600));
    let css = format!("{sel} {{ min-width: 1px }} :not({sel}) {{ width: 1px }}");
    e.add_sheet(parse_stylesheet(&css, Origin::Author, &CssLimits::default()).0);
    let s = e.style_document(&d);
    let st = s.get(last).unwrap();
    assert_eq!(st.min_width, Length::Auto);
    assert_eq!(st.width, Length::Px(PX));
}

#[test]
fn nested_media_limit() {
    let css = format!("{} p {{ color: red }}", "@media screen {".repeat(40_000));
    let (s, errs) = parse_stylesheet(&css, Origin::Author, &CssLimits::default());
    assert_eq!(s.rule_count(), 0);
    assert!(errs.iter().any(|e| e.kind == CssErrorKind::LimitExceeded));
    let css = format!("{} p {{ color: red }}", "@media screen {".repeat(10));
    let (s, _) = parse_stylesheet(&css, Origin::Author, &CssLimits::default());
    assert_eq!(s.rule_count(), 1);
}

/// Saturated integers and huge values never overflow (selectors, lengths, media).
#[test]
fn extreme_numbers() {
    for sel in [
        "li:nth-child(-n-2147483648)",
        "li:nth-child(2147483647n+2147483647)",
        "li:nth-last-of-type(-2147483648n-2147483648)",
        "li:nth-child(-2147483648n+1)",
        "li:nth-of-type(99999999999n-99999999999)",
    ] {
        let _ = matched(TREE, sel);
    }
    assert_eq!(matched(TREE, "li:nth-child(-2147483648n+1)"), vec!["l"]);
    let css = "#a { width: 1e39px; height: 99999999999999999999%; font-size: 1e30em;
                    line-height: 1e30; margin-left: -1e39px; text-indent: 1e30vw;
                    border-left: 1e39px solid; padding-top: 1e39in }
               #b { font-size: 1e30%; line-height: 1e30%; margin: 1e30rem }
               @media (min-width: 1e39px) { #a { color: red } }
               @media (max-width: -1e39px) { #a { color: red } }";
    let (d, s) = style("<!DOCTYPE html><div id=a><p id=b>x</p></div>", css);
    let a = get(&d, &s, "a");
    let b = get(&d, &s, "b");
    assert!(matches!(a.width, Length::Px(w) if w > 0));
    assert_ne!(a.color, Rgba::new(255, 0, 0, 255));
    let _ = a.line_height_px(0);
    let _ = b.line_height_px(0);
    let _ = a.height.resolve(i32::MAX);
    let _ = a.width.resolve(i32::MIN);
    let _ = b.margin.left.resolve(i32::MAX);
}

#[test]
fn stylesheet_limits() {
    let l = CssLimits {
        max_rules: 10,
        ..CssLimits::default()
    };
    let css = "p { color: red }\n".repeat(100);
    let (s, errs) = parse_stylesheet(&css, Origin::Author, &l);
    assert_eq!(s.rule_count(), 10);
    assert!(errs.iter().any(|e| e.kind == CssErrorKind::LimitExceeded));
    let l = CssLimits {
        max_stylesheet_bytes: 20,
        ..CssLimits::default()
    };
    let (s, errs) = parse_stylesheet("p { color: red } q { color: blue }", Origin::Author, &l);
    assert!(s.rule_count() <= 1);
    assert!(errs.iter().any(|e| e.kind == CssErrorKind::LimitExceeded));
}

#[test]
fn computed_style_is_hashable_value() {
    use std::collections::HashSet;
    let a = ComputedStyle::initial();
    let mut b = a.clone();
    let mut set = HashSet::new();
    set.insert(a.clone());
    assert!(set.contains(&b));
    b.font_size += 1;
    assert!(!set.contains(&b));
    assert_eq!(a.display, Display::Inline);
    assert_eq!(a.font_size, 16 * PX);
}

/// Seeded random CSS-like input through every entry point (a local stand-in for the fuzz
/// targets): no panic, deterministic results, and `SEL` ≡ `:is(SEL)` for valid simple lists.
#[test]
fn random_input_smoke() {
    use resincore_css::syntax;
    const PIECES: &[&str] = &[
        "p",
        "div",
        "*",
        "#a",
        ".x",
        ".y",
        "[title]",
        "[data-v^=abc i]",
        ":first-child",
        ":nth-child(2n+1)",
        ":nth-last-of-type(-n+2)",
        ":not(",
        ":is(",
        ":where(",
        ")",
        ",",
        " ",
        ">",
        "+",
        "~",
        "::before",
        ":hover",
        ":root",
        ":empty",
        ":lang(th)",
        "li",
        "em",
        "{",
        "}",
        ";",
        ":",
        "color",
        "red",
        "var(--a",
        "--a",
        "!important",
        "1px",
        "50%",
        "@media",
        "(min-width: 10px)",
        "url(",
        "'",
        "\"",
        "\\",
        "/*",
        "*/",
        "<!--",
        "-->",
        "rgb(",
        "#fff",
        "inherit",
        "-2147483648",
        "1e39",
        ":nth-child(-n-2147483648)",
        "99999999999999999999%",
        "-1e30em",
        "e9",
        "u+1?",
        "\u{e01}",
        "\0",
    ];
    let html = "<!DOCTYPE html><div id=a class='x y' title=t data-v=abc><p class=x>1</p><p>2<em>3</em></p><span class=y></span><ul><li>a</li><li>b</li><li>c</li></ul></div>";
    let d = doc(html);
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let l = CssLimits {
        max_rules: 32,
        max_selector_nesting: 8,
        ..CssLimits::default()
    };
    for _ in 0..1500 {
        let n = (next() % 12) as usize + 1;
        let input: String = (0..n)
            .map(|_| PIECES[(next() % PIECES.len() as u64) as usize])
            .collect();
        let p = syntax::parse_component_value_list(&input, true);
        let _ = syntax::parse_anb(&p.items, 0, p.items.len());
        let _ = syntax::parse_one_rule(&input, false);
        let _ = syntax::parse_blocks_contents(&input, false);
        let _ = resincore_css::color::parse_color(&input);
        // As a whole stylesheet, and as a selector.
        let (s1, _) = parse_stylesheet(&input, Origin::Author, &l);
        assert!(s1.rule_count() <= 32);
        let css = format!("{input} {{ min-width: 1px }}\n:is({input}) {{ min-height: 1px }}");
        let plain_ok =
            parse_stylesheet(&format!("{input} {{ min-width: 1px }}"), Origin::Author, &l)
                .0
                .rule_count()
                == 1;
        let simple = !input.contains(['{', '}', ';', '"', '\'', '\\', '/', '<', '@', '\0'])
            && !input.contains("-->");
        let mut e = StyleEngine::with_limits(Viewport::from_px(800, 600), l);
        e.add_sheet(s1);
        e.add_sheet(parse_stylesheet(&css, Origin::Author, &l).0);
        let a = e.style_document(&d);
        let b = e.style_document(&d);
        assert_eq!(a.group_count(), b.group_count());
        let root = d.get(d.root()).unwrap();
        for el in root.descendants().filter(|n| n.is_element()) {
            let st = a.get(el.id()).expect("styled");
            assert_eq!(Some(st), b.get(el.id()));
            if plain_ok && simple {
                assert_eq!(
                    st.min_width == Length::Px(PX),
                    st.min_height == Length::Px(PX),
                    "{input:?} vs :is() on <{}>",
                    el.local_name()
                );
            }
        }
    }
}

// ----- generated content (::before / ::after) and counters -----

/// The text of the `::before` (`after == false`) or `::after` of `#id`, when it has a box.
fn pseudo_text(d: &Document, s: &Styles, id: &str, after: bool) -> Option<String> {
    s.pseudo(by_id(d, id), after).map(|(_, t)| t.to_string())
}

#[test]
fn pseudo_elements_generate_boxes_with_content() {
    let (d, s) = style(
        r#"<div id=a class=k></div><div id=b></div><div id=c class=k title="tt"></div>"#,
        r#".k::before { content: ""; width: 7px; height: 7px; background: #f00 }
           .k:after { content: "[" attr(title) "]" }
           #b::before { width: 7px }
           #c::before { display: none }"#,
    );
    // Empty content generates a box; no `content` (normal) does not.
    assert_eq!(pseudo_text(&d, &s, "a", false).as_deref(), Some(""));
    assert_eq!(pseudo_text(&d, &s, "a", true).as_deref(), Some("[]"));
    assert_eq!(pseudo_text(&d, &s, "b", false), None);
    assert_eq!(pseudo_text(&d, &s, "c", false), None);
    assert_eq!(pseudo_text(&d, &s, "c", true).as_deref(), Some("[tt]"));
    let (sid, _) = s.pseudo(by_id(&d, "a"), false).unwrap();
    let ps = s.style(sid).unwrap();
    assert_eq!(ps.width, Length::Px(7 * PX));
    assert_eq!(ps.background_color, Rgba::new(255, 0, 0, 255));
    // The element itself is not styled by the pseudo-element rules.
    assert_eq!(get(&d, &s, "a").width, Length::Auto);
}

#[test]
fn pseudo_elements_are_blockified_in_flex_and_grid() {
    let (d, s) = style(
        r#"<span id=f style="display:inline-flex"></span><div id=g style="display:grid"></div><span id=i></span>"#,
        r#"span::before, div::before { content: "" }"#,
    );
    let disp = |id: &str| {
        let (sid, _) = s.pseudo(by_id(&d, id), false).unwrap();
        s.style(sid).unwrap().display
    };
    assert_eq!(disp("f"), Display::Block);
    assert_eq!(disp("g"), Display::Block);
    assert_eq!(disp("i"), Display::Inline);
}

#[test]
fn counters_in_generated_content() {
    let (d, s) = style(
        r#"<div><ol id=o><li id=l1>a</li><li id=l2>b</li><li id=h style="display:none">x</li><li id=l3>c<ol><li id=n1>d</li></ol></li></ol><p id=q></p></div><p id=p></p>"#,
        r#"ol { counter-reset: route }
           li { counter-increment: route }
           li::before { content: counter(route, decimal-leading-zero) ". " }
           #n1::after { content: counters(route, ".") " " counter(route, upper-roman) }
           p::before { content: counter(route) }"#,
    );
    assert_eq!(pseudo_text(&d, &s, "l1", false).as_deref(), Some("01. "));
    assert_eq!(pseudo_text(&d, &s, "l2", false).as_deref(), Some("02. "));
    // A `display: none` element changes no counter.
    assert_eq!(pseudo_text(&d, &s, "l3", false).as_deref(), Some("03. "));
    assert_eq!(pseudo_text(&d, &s, "n1", true).as_deref(), Some("3.1 I"));
    // A following sibling of the list is in the scope of its counter; the sibling of its
    // parent is not (a new counter at 0).
    assert_eq!(pseudo_text(&d, &s, "q", false).as_deref(), Some("3"));
    assert_eq!(pseudo_text(&d, &s, "p", false).as_deref(), Some("0"));
}
