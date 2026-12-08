//! Table layout (CSS 2.1 §17, WP-L3): geometry from HTML laid out with the real cascade
//! (`resincore-css`, UA sheet included) and the fixture shaper (8 px per character at 16 px,
//! line height 16 px, ascent 12 px). Expected values are derived by hand from CSS 2.1 §17
//! and, where CSS 2.1 leaves it open, the CSS Tables 3 draft.

use resincore_dom::{Document, NodeId, NodeKind};
use resincore_layout::adapters::CssStyles;
use resincore_layout::fixtures::{MonoShaper, SimpleBreaker};
use resincore_layout::{FragmentKind, FragmentTree, LayoutInput, LayoutLimits, PX, Rect};

struct Laid {
    doc: Document,
    tree: FragmentTree,
}

fn lay_with(html: &str, width_px: i32, hints: bool) -> Laid {
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    let mut engine = resincore_css::StyleEngine::new(resincore_css::Viewport::from_px(
        width_px.max(1) as u32,
        600,
    ));
    engine.set_options(resincore_css::StyleOptions {
        presentational_hints: hints,
        form_controls: false,
    });
    let styles = engine.style_document(&doc);
    let css = CssStyles::new(&styles);
    let shaper = MonoShaper::default();
    let input = LayoutInput {
        doc: &doc,
        styles: &css,
        fonts: &shaper,
        breaks: &SimpleBreaker,
        viewport_width: width_px * PX,
        viewport_height: 600 * PX,
    };
    let tree = resincore_layout::layout(&input, &LayoutLimits::default()).expect("layout");
    if let Err(e) = tree.validate() {
        panic!("invalid fragment tree: {e}");
    }
    Laid { doc, tree }
}

fn lay(html: &str) -> Laid {
    lay_with(html, 800, false)
}

fn find(doc: &Document, id: &str) -> Option<NodeId> {
    let root = doc.get(doc.root())?;
    root.descendants()
        .find(|n| n.kind() == NodeKind::Element && n.attr(resincore_common::atoms::ID) == Some(id))
        .map(|n| n.id())
}

impl Laid {
    /// Border boxes of the box fragments of element `id`, in fragment order.
    fn boxes(&self, id: &str) -> Vec<Rect> {
        let Some(node) = find(&self.doc, id) else {
            return Vec::new();
        };
        self.tree
            .fragments
            .iter()
            .filter(|f| f.node == Some(node))
            .filter_map(|f| match f.kind {
                FragmentKind::Box { border_box, .. } => Some(border_box),
                _ => None,
            })
            .collect()
    }

    /// The rect of `id` in px: `[x, y, w, h]`. For a table, the last fragment (the table
    /// box; the first is its wrapper).
    fn r(&self, id: &str) -> [f64; 4] {
        let b = self.boxes(id);
        let r = b
            .last()
            .copied()
            .unwrap_or_else(|| panic!("no fragment for #{id}"));
        [r.x, r.y, r.width, r.height].map(|v| f64::from(v) / 64.0)
    }

    fn wrapper(&self, id: &str) -> [f64; 4] {
        let b = self.boxes(id);
        let r = b
            .first()
            .copied()
            .unwrap_or_else(|| panic!("no fragment for #{id}"));
        [r.x, r.y, r.width, r.height].map(|v| f64::from(v) / 64.0)
    }

    /// Baselines (px) of the text inside fragment subtree of `id`.
    fn text_y(&self, id: &str) -> Vec<f64> {
        let Some(node) = find(&self.doc, id) else {
            return Vec::new();
        };
        let mut stack: Vec<usize> = self
            .tree
            .fragments
            .iter()
            .enumerate()
            .filter(|(_, f)| f.node == Some(node))
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        while let Some(i) = stack.pop() {
            let f = &self.tree.fragments[i];
            if let FragmentKind::Text { origin, .. } = f.kind {
                out.push(f64::from(origin.y) / 64.0);
            }
            stack.extend(f.children.start as usize..f.children.end as usize);
        }
        out.sort_by(f64::total_cmp);
        out.dedup();
        out
    }
}

const BODY: &str = "<!DOCTYPE html><body style=\"margin:0\">";

fn doc(s: &str) -> String {
    format!("{BODY}{s}")
}

#[test]
fn simple_grid_with_spacing() {
    // border-spacing 2px (UA), padding 1px (UA) on cells; "ab" is 16px wide.
    let l = lay(&doc(
        "<table id=t><tr><td id=a>ab</td><td id=b>abcd</td></tr><tr><td id=c>a</td><td id=d></td></tr></table>",
    ));
    // Column 1: 16 + 2 = 18, column 2: 32 + 2 = 34; table = 2 + 18 + 2 + 34 + 2 = 58.
    assert_eq!(l.r("t"), [0.0, 0.0, 58.0, 2.0 + 18.0 + 2.0 + 18.0 + 2.0]);
    assert_eq!(l.r("a"), [2.0, 2.0, 18.0, 18.0]);
    assert_eq!(l.r("b"), [22.0, 2.0, 34.0, 18.0]);
    assert_eq!(l.r("c"), [2.0, 22.0, 18.0, 18.0]);
    assert_eq!(l.r("d"), [22.0, 22.0, 34.0, 18.0]);
}

/// No spacing; cells keep the UA padding of 1px.
const T0: &str = "<table id=t style=\"border-spacing:0\">";

impl Laid {
    /// Style of the first box fragment of `id`.
    fn style(&self, id: &str) -> Option<resincore_layout::StyleId> {
        let node = find(&self.doc, id)?;
        self.tree
            .fragments
            .iter()
            .filter(|f| f.node == Some(node))
            .find_map(|f| match f.kind {
                FragmentKind::Box { style, .. } => Some(style),
                _ => None,
            })
    }
}

#[test]
fn colspan_and_rowspan() {
    // Columns: "ab" + 2 = 18, 18, "x" + 2 = 10; the colspan cell needs 34 <= 36.
    let l = lay(&doc(&format!(
        "{T0}<tr><td id=a colspan=2>abcd</td><td id=b rowspan=2>x</td></tr>\
         <tr><td id=c>ab</td><td id=d>ab</td></tr></table>"
    )));
    assert_eq!(l.r("t"), [0.0, 0.0, 46.0, 36.0]);
    assert_eq!(l.r("a"), [0.0, 0.0, 36.0, 18.0]);
    assert_eq!(l.r("b"), [36.0, 0.0, 10.0, 36.0]);
    assert_eq!(l.r("c"), [0.0, 18.0, 18.0, 18.0]);
    assert_eq!(l.r("d"), [18.0, 18.0, 18.0, 18.0]);
}

#[test]
fn rowspan_zero_spans_to_the_end_of_its_group_and_spans_are_capped() {
    let l = lay(&doc(&format!(
        "{T0}<tbody><tr><td id=a rowspan=0>a</td><td>b</td></tr><tr><td>c</td></tr>\
         <tr><td>d</td></tr></tbody><tbody><tr><td id=e>e</td></tr></tbody></table>"
    )));
    assert_eq!(l.r("a"), [0.0, 0.0, 10.0, 54.0]);
    assert_eq!(l.r("e"), [0.0, 54.0, 10.0, 18.0]);
    // colspan is capped at 1000 columns: layout stays bounded.
    let l = lay(&doc(&format!(
        "{T0}<tr><td id=a colspan=100000>a</td></tr><tr><td id=b>b</td></tr></table>"
    )));
    assert_eq!(l.r("a")[3], 18.0);
    assert_eq!(l.r("b")[1], 18.0);
}

#[test]
fn header_first_footer_last() {
    let l = lay(&doc(&format!(
        "{T0}<tfoot><tr><td id=f>f</td></tr></tfoot><tbody><tr><td id=b>b</td></tr></tbody>\
         <thead><tr><td id=h>h</td></tr></thead></table>"
    )));
    assert_eq!(l.r("h")[1], 0.0);
    assert_eq!(l.r("b")[1], 18.0);
    assert_eq!(l.r("f")[1], 36.0);
}

#[test]
fn captions_top_and_bottom() {
    let l = lay(&doc(&format!(
        "{T0}<caption id=c1>abc</caption><caption id=c2 style=\"caption-side:bottom\">ab</caption>\
         <tr><td id=a>abcdef</td></tr></table>"
    )));
    // The table is as wide as its cell (48 + 2); captions take that width.
    assert_eq!(l.wrapper("t"), [0.0, 0.0, 50.0, 16.0 + 18.0 + 16.0]);
    assert_eq!(l.r("c1"), [0.0, 0.0, 50.0, 16.0]);
    assert_eq!(l.r("t"), [0.0, 16.0, 50.0, 18.0]);
    assert_eq!(l.r("c2"), [0.0, 34.0, 50.0, 16.0]);
    // A wide caption widens the table to its min-content width.
    let l = lay(&doc(&format!(
        "{T0}<caption id=c>abcdefghij</caption><tr><td id=a>a</td></tr></table>"
    )));
    assert_eq!(l.r("t")[2], 80.0);
    assert_eq!(l.r("a")[2], 80.0);
}

#[test]
fn fixed_layout_uses_the_first_row() {
    let l = lay(&doc(
        "<table id=t style=\"table-layout:fixed;width:200px;border-spacing:0\"><tr>\
         <td id=a style=\"width:50px;padding:0\">aaaaaaaaaaaa</td><td id=b style=\"padding:0\">b</td>\
         </tr><tr><td id=c style=\"width:150px;padding:0\">c</td><td>d</td></tr></table>",
    ));
    assert_eq!(l.r("t"), [0.0, 0.0, 200.0, 16.0 + 18.0]);
    assert_eq!(l.r("a"), [0.0, 0.0, 50.0, 16.0]);
    assert_eq!(l.r("b"), [50.0, 0.0, 150.0, 16.0]);
    assert_eq!(l.r("c")[2], 50.0);
}

#[test]
fn auto_layout_distributes_excess_and_percentages() {
    // Excess width goes to auto columns in proportion to their max-content widths.
    let l = lay(&doc(
        "<table id=t style=\"width:300px;border-spacing:0\"><tr>\
         <td id=a style=\"padding:0\">aaaa</td><td id=b style=\"padding:0\">aaaaaaaa</td></tr></table>",
    ));
    assert_eq!(l.r("a")[2], 100.0);
    assert_eq!(l.r("b")[2], 200.0);
    // A percentage column takes its share of the table.
    let l = lay(&doc("<table style=\"width:400px;border-spacing:0\"><tr>\
         <td id=a style=\"width:25%;padding:0\">a</td><td id=b style=\"padding:0\">b</td></tr></table>"));
    assert_eq!(l.r("a")[2], 100.0);
    assert_eq!(l.r("b"), [100.0, 0.0, 300.0, 16.0]);
    // A fixed-width cell keeps its width; min-content wins over a too-small width.
    let l = lay(&doc(
        "<table style=\"border-spacing:0\"><tr><td id=a style=\"width:40px;padding:0\">a</td>\
         <td id=b style=\"width:8px;padding:0\">abcd</td></tr></table>",
    ));
    assert_eq!(l.r("a")[2], 40.0);
    assert_eq!(l.r("b")[2], 32.0);
    // The table is never narrower than its columns' min-content widths.
    let l = lay_with(
        &doc(
            "<table id=t style=\"width:10px;border-spacing:0\"><tr><td style=\"padding:0\">abc</td></tr></table>",
        ),
        800,
        false,
    );
    assert_eq!(l.r("t")[2], 24.0);
}

#[test]
fn collapsed_borders_split_between_cells() {
    // All edges 2px: half (1px) on each side of every grid line.
    let l = lay(&doc(
        "<table id=t style=\"border-collapse:collapse;border:2px solid black\"><tr>\
         <td id=a style=\"border:2px solid red;padding:0\">ab</td>\
         <td id=b style=\"border:2px solid red;padding:0\">ab</td></tr></table>",
    ));
    assert_eq!(l.r("a"), [1.0, 1.0, 18.0, 18.0]);
    assert_eq!(l.r("b"), [19.0, 1.0, 18.0, 18.0]);
    assert_eq!(l.r("t"), [0.0, 0.0, 38.0, 20.0]);
    // The wider border wins its edge: b's 6px left edge beats a's 2px right edge.
    let l = lay(&doc("<table id=t style=\"border-collapse:collapse\"><tr>\
         <td id=a style=\"border:2px solid red;padding:0\">ab</td>\
         <td id=b style=\"border:6px solid blue;padding:0\">ab</td></tr></table>"));
    let a = l.r("a");
    let b = l.r("b");
    assert_eq!(a[0] + a[2], b[0], "cells share the grid line");
    // a: 1 + 16 + 3; b: 3 + 16 + 3.
    assert_eq!(a[2], 20.0);
    assert_eq!(b[2], 22.0);
}

#[test]
fn hidden_border_suppresses_its_edge() {
    // a's hidden right border beats b's wider left border: no border on that line.
    let l = lay(&doc(
        "<table id=t style=\"border-collapse:collapse\"><tr>         <td id=a style=\"border:2px solid red;border-right-style:hidden;padding:0\">ab</td>         <td id=b style=\"border:6px solid blue;padding:0\">ab</td></tr></table>",
    ));
    let (a, b) = (l.r("a"), l.r("b"));
    assert_eq!(a[0] + a[2], b[0], "cells share the grid line");
    // a: 1 + 16 + 0; b: 0 + 16 + 3.
    assert_eq!((a[2], b[2]), (17.0, 19.0));
    // A hidden table border removes the cells' borders on the outer edges too.
    let l = lay(&doc(
        "<table id=t style=\"border-collapse:collapse;border:4px hidden\"><tr>         <td id=a style=\"border:2px solid red;padding:0\">ab</td></tr></table>",
    ));
    assert_eq!(l.r("a"), [0.0, 0.0, 16.0, 16.0]);
    // In the separated model `hidden` is just `none`.
    let l = lay(&doc(
        "<table id=t style=\"border-spacing:0\"><tr>         <td id=a style=\"border:2px hidden;padding:0\">ab</td></tr></table>",
    ));
    assert_eq!(l.r("a")[2], 16.0);
}

#[test]
fn empty_cells_hide_and_show() {
    let html = |v: &str| {
        doc(&format!(
            "<table style=\"empty-cells:{v}\"><tr><td id=a style=\"background:red\"></td>\
             <td id=b style=\"background:red\">x</td></tr></table>"
        ))
    };
    let hide = lay(&html("hide"));
    assert_eq!(hide.style("a"), Some(resincore_layout::StyleId::ANONYMOUS));
    assert_ne!(hide.style("b"), Some(resincore_layout::StyleId::ANONYMOUS));
    let show = lay(&html("show"));
    assert_ne!(show.style("a"), Some(resincore_layout::StyleId::ANONYMOUS));
}

#[test]
fn vertical_align_in_cells() {
    let l = lay(&doc(&format!(
        "{T0}<tr><td id=p style=\"height:50px;vertical-align:top;padding:0\">a</td>\
         <td id=m style=\"vertical-align:middle;padding:0\">a</td>\
         <td id=b style=\"vertical-align:bottom;padding:0\">a</td>\
         <td id=s style=\"vertical-align:baseline;padding:0\">a</td></tr></table>"
    )));
    assert_eq!(l.text_y("p"), vec![12.0]);
    assert_eq!(l.text_y("m"), vec![17.0 + 12.0]);
    assert_eq!(l.text_y("b"), vec![34.0 + 12.0]);
    assert_eq!(l.text_y("s"), vec![12.0]);
    // Baseline alignment moves the smaller first line down to the row's baseline.
    let l = lay(&doc(&format!(
        "{T0}<tr><td id=a style=\"padding:0\"><span style=\"font-size:32px\">A</span></td>\
         <td id=b style=\"padding:0\">b</td></tr></table>"
    )));
    let a = l.text_y("a");
    let b = l.text_y("b");
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert!(b[0] > 12.0, "b moved down to the row baseline: {b:?}");
}

#[test]
fn anonymous_table_objects() {
    // A cell directly in a table and inline content after it: one anonymous row, two cells.
    let l = lay(&doc(
        "<div id=t style=\"display:table\"><div id=c style=\"display:table-cell\">ab</div>cd</div>",
    ));
    assert_eq!(l.r("c"), [0.0, 0.0, 16.0, 16.0]);
    assert_eq!(l.r("t")[2], 32.0);
    // Consecutive non-cell boxes in a row share one anonymous cell (stacked).
    let l = lay(&doc(
        "<div style=\"display:table\"><div style=\"display:table-row\">\
         <div id=x>a</div><div id=y>bcd</div><div id=z style=\"display:table-cell\">e</div>\
         </div></div>",
    ));
    assert_eq!(l.r("x"), [0.0, 0.0, 24.0, 16.0]);
    assert_eq!(l.r("y"), [0.0, 16.0, 24.0, 16.0]);
    assert_eq!(l.r("z"), [24.0, 0.0, 8.0, 32.0]);
    // White space between table parts makes no cell.
    let l = lay(&doc(&format!(
        "{T0}\n <tr>\n  <td id=a>a</td>\n </tr>\n</table>"
    )));
    assert_eq!(l.r("t"), [0.0, 0.0, 10.0, 18.0]);
}

#[test]
fn inline_table_sits_on_the_line() {
    let l = lay(&doc(
        "<div>ab<table id=t style=\"display:inline-table;border-spacing:0\">\
         <tr><td style=\"padding:0\">cd</td></tr></table>ef</div>",
    ));
    assert_eq!(l.r("t"), [16.0, 0.0, 16.0, 16.0]);
}

#[test]
fn auto_margins_center_the_table() {
    let l = lay(&doc(
        "<table id=t style=\"margin:0 auto;border-spacing:0\"><tr><td style=\"padding:0\">abcd</td></tr></table>",
    ));
    assert_eq!(l.r("t"), [384.0, 0.0, 32.0, 16.0]);
}

#[test]
fn row_and_table_heights() {
    // A row's height and the table's height are minimums; extra table height goes to rows.
    let l = lay(&doc(
        "<table id=t style=\"height:100px;border-spacing:0\"><tr style=\"height:30px\">\
         <td id=a style=\"padding:0\">a</td></tr><tr><td id=b style=\"padding:0\">b</td></tr></table>",
    ));
    assert_eq!(l.r("t")[3], 100.0);
    let a = l.r("a");
    let b = l.r("b");
    assert_eq!(a[3] + b[3], 100.0);
    assert!(a[3] > b[3]);
    // A cell's height grows its row; overflowing content grows it further.
    let l = lay(&doc(&format!(
        "{T0}<tr><td id=a style=\"height:40px;padding:0\">a</td><td id=b style=\"padding:0\">b</td></tr>\
         <tr><td id=c style=\"height:5px;padding:0\"><div style=\"height:20px\"></div></td></tr></table>"
    )));
    assert_eq!(l.r("a")[3], 40.0);
    assert_eq!(l.r("b")[3], 40.0);
    assert_eq!(l.r("c")[3], 20.0);
}

#[test]
fn percent_height_inside_a_fixed_height_cell() {
    let l = lay(&doc(&format!(
        "{T0}<tr><td style=\"height:80px;padding:0\"><div id=d style=\"height:50%\"></div></td></tr></table>"
    )));
    assert_eq!(l.r("d")[3], 40.0);
}

#[test]
fn visibility_collapse_removes_rows_and_columns() {
    let l = lay(&doc(
        "<table id=t style=\"border-spacing:10px\"><col><col style=\"visibility:collapse\"><col>\
         <tr><td id=a style=\"padding:0\">a</td><td style=\"padding:0\">bb</td><td id=c style=\"padding:0\">c</td></tr>\
         <tr style=\"visibility:collapse\"><td style=\"padding:0\">a</td><td>b</td><td>c</td></tr>\
         <tr><td id=d style=\"padding:0\">d</td><td>e</td><td>f</td></tr></table>",
    ));
    // Columns 8 and 10 (f has the UA padding) with three spacings; rows 16 and 18.
    assert_eq!(l.r("t"), [0.0, 0.0, 48.0, 64.0]);
    assert_eq!(l.r("c")[0], 28.0);
    assert_eq!(l.r("d")[1], 36.0);
}

#[test]
fn positioned_row_contains_absolute_children() {
    let l = lay(&doc(&format!(
        "{T0}<tr><td style=\"padding:0\"><div style=\"height:30px\"></div></td></tr>\
         <tr style=\"position:relative\"><td style=\"padding:0\">a\
         <div id=x style=\"position:absolute;left:5px;top:3px;width:10px;height:10px\"></div></td></tr></table>"
    )));
    // The second row starts at y = 30.
    assert_eq!(l.r("x"), [5.0, 33.0, 10.0, 10.0]);
}

#[test]
fn presentational_hints_when_enabled() {
    let html = doc(
        "<table id=t width=200 cellpadding=5 cellspacing=3 border=1><tr><td id=a>ab</td></tr></table>",
    );
    let l = lay_with(&html, 800, true);
    assert_eq!(l.r("t"), [0.0, 0.0, 200.0, 1.0 + 3.0 + 28.0 + 3.0 + 1.0]);
    // Cell: 1px border (from `border`), 5px padding, 3px spacing.
    assert_eq!(l.r("a"), [4.0, 4.0, 192.0, 28.0]);
    let l = lay_with(
        &doc("<table id=t align=center width=100><tr><td>a</td></tr></table>"),
        800,
        true,
    );
    assert_eq!(l.r("t")[0], 350.0);
    // Off by default: the attributes do nothing.
    let l = lay_with(&html, 800, false);
    assert_ne!(l.r("t")[2], 200.0);
}

#[test]
fn center_and_align_attributes_align_tables() {
    // HTML "align descendants": `<center>` (UA `text-align: center`) centres a table with
    // fixed margins; `align` on an ancestor `div` does with hints on.
    let t = "<table id=t style=\"width:200px;border-spacing:0\"><tr><td>a</td></tr></table>";
    let l = lay(&doc(&format!("<center><div>{t}</div></center>")));
    assert_eq!(l.r("t")[0], 300.0);
    let l = lay_with(&doc(&format!("<div align=center>{t}</div>")), 800, true);
    assert_eq!(l.r("t")[0], 300.0);
    let l = lay_with(&doc(&format!("<div align=right>{t}</div>")), 800, true);
    assert_eq!(l.r("t")[0], 600.0);
    // Off without hints, after CSS overrides `text-align`, and in a cell without `align`:
    // the walk stops at the enclosing table (as the quirks-mode `table` rule does).
    let l = lay_with(&doc(&format!("<div align=center>{t}</div>")), 800, false);
    assert_eq!(l.r("t")[0], 0.0);
    let l = lay(&doc(&format!(
        "<center><div style=\"text-align:left\">{t}</div></center>"
    )));
    assert_eq!(l.r("t")[0], 0.0);
    let l = lay(&doc(&format!(
        "<center><table style=\"width:400px;border-spacing:0\"><tr><td style=\"padding:0\">{t}\
         </td></tr></table></center>"
    )));
    assert_eq!(l.r("t")[0], 200.0);
    let l = lay(&doc(&format!(
        "<center><table style=\"width:400px;border-spacing:0\"><tr><td align=right style=\"padding:0;text-align:right\">{t}</td></tr></table></center>"
    )));
    assert_eq!(l.r("t")[0], 400.0);
}

#[test]
fn deep_nesting_and_huge_tables_stay_bounded() {
    // 2,000 nested tables: no recursion over depth.
    let mut s = String::from(BODY);
    for _ in 0..2000 {
        s.push_str("<table><tr><td>");
    }
    s.push('x');
    let l = lay(&s);
    assert!(!l.tree.fragments.is_empty());
    // 300 x 300 cells.
    let mut s = String::from(BODY);
    s.push_str("<table>");
    for _ in 0..300 {
        s.push_str("<tr>");
        for _ in 0..300 {
            s.push_str("<td>a");
        }
    }
    let l = lay(&s);
    assert!(!l.tree.fragments.is_empty());
    // Pathological spans and stray parts.
    let l = lay(&doc(
        "<table><colgroup span=100000><col span=100000></colgroup>\
         <tr><td colspan=0 rowspan=0>a<td rowspan=65535>b</tr><caption>c</caption>\
         <tr><th colspan=999>d</th><td colspan=999>e</td></table>\
         <div style=\"display:table-row\"><div style=\"display:table-cell\">f</div></div>",
    ));
    assert!(!l.tree.fragments.is_empty());
}
