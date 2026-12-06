//! Simple tables: fitting, not fitting, nested (phase-1 design §9.2, row "table").

mod common;

use common::*;

fn row(tag: &'static str, cells: &[&str]) -> N {
    e("tr", cells.iter().map(|c| e(tag, vec![t(c)])).collect())
}

fn table(kids: Vec<N>) -> N {
    e("table", kids)
}

#[test]
fn table_that_fits_is_a_grid() {
    let doc = body(vec![
        e("p", vec![t("before")]),
        table(vec![
            e("caption", vec![t(" Prices ")]),
            e("thead", vec![row("th", &["Item", "Price", "Note"])]),
            e(
                "tbody",
                vec![
                    row("td", &["Apple", "10", ""]),
                    row("td", &["Watermelon", "120", "big"]),
                ],
            ),
            e("tfoot", vec![row("td", &["Total", "130"])]),
        ]),
        e("p", vec![t("after")]),
    ]);
    assert_eq!(
        render(&doc),
        lines(&[
            "before",
            "",
            "Prices",
            "Item       | Price | Note",
            "-------------------------",
            "Apple      | 10    |",
            "Watermelon | 120   | big",
            "Total      | 130   |",
            "",
            "after"
        ])
    );
}

#[test]
fn grid_columns_use_display_width() {
    let doc = body(vec![table(vec![e(
        "tbody",
        vec![
            row("td", &["ที่นั่น", "x"]),
            row("td", &["日本", "y"]),
            row("td", &["a", "z"]),
        ],
    )])]);
    assert_eq!(render(&doc), lines(&["ที่นั่น  | x", "日本 | y", "a    | z"]));
}

#[test]
fn table_that_does_not_fit_is_one_cell_per_line() {
    let long = "word ".repeat(20);
    let doc = body(vec![
        table(vec![
            e("caption", vec![t("Wide")]),
            e("thead", vec![row("th", &["Name", "Description"])]),
            e(
                "tbody",
                vec![
                    row("td", &["First", long.trim()]),
                    row("td", &["Second", "short"]),
                ],
            ),
        ]),
        e("p", vec![t("after")]),
    ]);
    let wrapped_a = "word ".repeat(16);
    let wrapped_b = "word ".repeat(4);
    assert_eq!(
        render(&doc),
        lines(&[
            "Wide",
            "",
            "Name",
            "Description",
            "",
            "First",
            wrapped_a.trim(),
            wrapped_b.trim(),
            "",
            "Second",
            "short",
            "",
            "after"
        ])
    );
    // With wrapping off every table fits.
    let out = render_w(&doc, 0);
    assert!(out.contains("First  | word word"), "{out}");
}

#[test]
fn table_fit_is_exact_at_the_limit() {
    // 4 + 3 + 3 = 10 columns.
    let doc = body(vec![table(vec![row("td", &["abcd", "efg"])])]);
    assert_eq!(render_w(&doc, 10), lines(&["abcd | efg"]));
    assert_eq!(render_w(&doc, 9), lines(&["abcd", "efg"]));
}

#[test]
fn nested_table_falls_back_and_inner_table_is_a_grid() {
    let inner = table(vec![e(
        "tbody",
        vec![row("td", &["i1", "i2"]), row("td", &["i3", "i4"])],
    )]);
    let doc = body(vec![table(vec![e(
        "tbody",
        vec![
            e(
                "tr",
                vec![e("td", vec![t("outer A")]), e("td", vec![inner])],
            ),
            row("td", &["outer B", "outer C"]),
        ],
    )])]);
    assert_eq!(
        render(&doc),
        lines(&[
            "outer A", "", "i1 | i2", "i3 | i4", "", "outer B", "outer C"
        ])
    );
}

#[test]
fn deeply_nested_tables() {
    let mut node = table(vec![row("td", &["core"])]);
    for i in 0..30 {
        let label = format!("level {i}");
        node = table(vec![e(
            "tr",
            vec![e("td", vec![N::T(label)]), e("td", vec![node])],
        )]);
    }
    let doc = body(vec![node]);
    let out = render(&doc);
    assert!(out.starts_with("level 29\n"), "{out}");
    assert!(out.ends_with("level 0\n\ncore\n"), "{out}");
}

#[test]
fn cell_with_block_falls_back() {
    let doc = body(vec![table(vec![
        row("td", &["a", "b"]),
        e(
            "tr",
            vec![
                e(
                    "td",
                    vec![e("p", vec![t("para one")]), e("p", vec![t("para two")])],
                ),
                e("td", vec![t("c")]),
            ],
        ),
    ])]);
    assert_eq!(
        render(&doc),
        lines(&["a", "b", "", "para one", "", "para two", "", "c"])
    );
}

#[test]
fn cell_with_br_falls_back() {
    let doc = body(vec![table(vec![e(
        "tr",
        vec![
            e("td", vec![t("line1"), e("br", vec![]), t("line2")]),
            e("td", vec![t("x")]),
        ],
    )])]);
    assert_eq!(render(&doc), lines(&["line1", "line2", "x"]));
}

#[test]
fn colspan_and_rowspan_are_one_cell() {
    let doc = body(vec![table(vec![
        e(
            "tr",
            vec![
                ea("td", &[("colspan", "2")], vec![t("wide")]),
                e("td", vec![t("c")]),
            ],
        ),
        e(
            "tr",
            vec![
                ea("td", &[("rowspan", "2")], vec![t("a")]),
                e("td", vec![t("b")]),
                e("td", vec![t("c")]),
                e("td", vec![t("d")]),
            ],
        ),
    ])]);
    assert_eq!(render(&doc), lines(&["wide | c |   |", "a    | b | c | d"]));
}

#[test]
fn empty_rows_and_whitespace_dropped() {
    let doc = body(vec![table(vec![
        t("\n  "),
        e(
            "tbody",
            vec![
                t("\n"),
                row("td", &["", "  "]),
                row("td", &["x", "y"]),
                t("  "),
            ],
        ),
    ])]);
    assert_eq!(render(&doc), lines(&["x | y"]));
}

#[test]
fn table_with_inline_markup_in_cells() {
    let doc = body(vec![table(vec![e(
        "tr",
        vec![
            e("td", vec![e("b", vec![t(" bold ")]), t("  text ")]),
            e("td", vec![ea("img", &[("alt", "pic")], vec![])]),
            e("td", vec![ea("input", &[("type", "checkbox")], vec![])]),
        ],
    )])]);
    assert_eq!(render(&doc), lines(&["bold text | [pic] | [ ]"]));
}

#[test]
fn text_outside_cells_falls_back() {
    let doc = body(vec![table(vec![t("stray"), row("td", &["a", "b"])])]);
    assert_eq!(render(&doc), lines(&["stray", "", "a", "b"]));
}

#[test]
fn table_inside_list_item_and_quote() {
    let doc = body(vec![e(
        "blockquote",
        vec![table(vec![row("td", &["a", "b"]), row("td", &["cc", "d"])])],
    )]);
    assert_eq!(render(&doc), lines(&["> a  | b", "> cc | d"]));
}

#[test]
fn table_without_rows_prints_caption_only() {
    let doc = body(vec![table(vec![e("caption", vec![t("Empty")])])]);
    assert_eq!(render(&doc), lines(&["Empty"]));
}
