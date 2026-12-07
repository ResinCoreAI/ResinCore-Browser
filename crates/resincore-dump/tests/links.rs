//! Links: numbering, duplicates, `<base href>`, relative → absolute (phase-1 design §9.2).

mod common;

use common::*;
use resincore_dump::TextOptions;
use resincore_url::Url;

fn render_at(doc: &resincore_dom::Document, url: &str) -> (String, resincore_dump::RenderStats) {
    render_opts(
        doc,
        &TextOptions {
            base_url: Some(Url::parse(url).unwrap()),
            ..TextOptions::default()
        },
    )
}

fn a(href: &str, text: &str) -> N {
    ea("a", &[("href", href)], vec![t(text)])
}

#[test]
fn numbering_in_order() {
    let doc = body(vec![e(
        "p",
        vec![
            a("https://a.example/", "A"),
            t(" "),
            a("https://b.example/", "B"),
            t(" "),
            a("https://c.example/", "C"),
        ],
    )]);
    let (out, stats) = render_opts(&doc, &TextOptions::default());
    assert_eq!(
        out,
        lines(&[
            "A[1] B[2] C[3]",
            "",
            "Links:",
            "[1] https://a.example/",
            "[2] https://b.example/",
            "[3] https://c.example/"
        ])
    );
    assert_eq!(stats.links, 3);
}

#[test]
fn duplicate_urls_share_a_number() {
    let doc = body(vec![
        e(
            "p",
            vec![
                a("https://a.example/x", "first"),
                t(" "),
                a("https://b.example/", "other"),
            ],
        ),
        e(
            "p",
            vec![
                a("/x", "again"),
                t(" "),
                // Same URL after resolution and serialization.
                a("HTTPS://A.EXAMPLE:443/x", "and again"),
            ],
        ),
    ]);
    let (out, stats) = render_at(&doc, "https://a.example/dir/page.html");
    assert_eq!(
        out,
        lines(&[
            "first[1] other[2]",
            "",
            "again[1] and again[1]",
            "",
            "Links:",
            "[1] https://a.example/x",
            "[2] https://b.example/"
        ])
    );
    assert_eq!(stats.links, 2);
}

#[test]
fn relative_resolved_against_document_url() {
    let doc = body(vec![e(
        "p",
        vec![
            a("other.html", "sibling"),
            t(" "),
            a("../up/", "up"),
            t(" "),
            a("?q=1", "query"),
            t(" "),
            a("#frag", "fragment"),
            t(" "),
            a("//cdn.example/x", "scheme-relative"),
            t(" "),
            a("", "self"),
        ],
    )]);
    let (out, _) = render_at(&doc, "https://example.com/a/b/page.html?old#top");
    assert_eq!(
        out,
        lines(&[
            "sibling[1] up[2] query[3] fragment[4] scheme-relative[5] self[6]",
            "",
            "Links:",
            "[1] https://example.com/a/b/other.html",
            "[2] https://example.com/a/up/",
            "[3] https://example.com/a/b/page.html?q=1",
            "[4] https://example.com/a/b/page.html?old#frag",
            "[5] https://cdn.example/x",
            "[6] https://example.com/a/b/page.html?old"
        ])
    );
}

#[test]
fn base_href_is_used() {
    let doc = page(
        vec![
            ea("base", &[("target", "_blank")], vec![]),
            ea("base", &[("href", "/docs/v2/")], vec![]),
            ea("base", &[("href", "https://ignored.example/")], vec![]),
        ],
        vec![e(
            "p",
            vec![a("intro.html", "Intro"), t(" "), a("/root", "Root")],
        )],
    );
    let (out, _) = render_at(&doc, "https://example.com/start/index.html");
    assert_eq!(
        out,
        lines(&[
            "Intro[1] Root[2]",
            "",
            "Links:",
            "[1] https://example.com/docs/v2/intro.html",
            "[2] https://example.com/root"
        ])
    );
}

#[test]
fn base_href_absolute_without_document_url() {
    let doc = page(
        vec![ea("base", &[("href", "https://base.example/dir/")], vec![])],
        vec![e("p", vec![a("x", "X")])],
    );
    let out = render(&doc);
    assert!(out.ends_with("[1] https://base.example/dir/x\n"), "{out}");
}

#[test]
fn relative_without_any_base_is_printed_as_written() {
    let doc = body(vec![e(
        "p",
        vec![a("page.html", "rel"), t(" "), a("https://x.example", "abs")],
    )]);
    assert_eq!(
        render(&doc),
        lines(&[
            "rel[1] abs[2]",
            "",
            "Links:",
            "[1] page.html",
            "[2] https://x.example/"
        ])
    );
}

#[test]
fn unresolvable_href_printed_as_written() {
    let doc = body(vec![e("p", vec![a("https://exa mple.com/", "bad")])]);
    let (out, _) = render_at(&doc, "https://example.com/");
    assert!(out.ends_with("[1] https://exa mple.com/\n"), "{out}");
}

#[test]
fn javascript_links_get_no_number() {
    let doc = body(vec![e(
        "p",
        vec![
            a("javascript:void(0)", "js"),
            t(" "),
            a("  JavaScript:alert(1)", "js2"),
            t(" "),
            a("https://ok.example/", "ok"),
        ],
    )]);
    let (out, stats) = render_at(&doc, "https://example.com/");
    assert_eq!(
        out,
        lines(&["js js2 ok[1]", "", "Links:", "[1] https://ok.example/"])
    );
    assert_eq!(stats.links, 1);
}

#[test]
fn link_mode_none() {
    let doc = body(vec![e("p", vec![a("https://a.example/", "A"), t(" b")])]);
    assert_eq!(render_no_links(&doc), lines(&["A b"]));
}

#[test]
fn link_around_image_and_empty_link() {
    let doc = body(vec![e(
        "p",
        vec![
            ea(
                "a",
                &[("href", "https://i.example/")],
                vec![ea("img", &[("alt", "logo")], vec![])],
            ),
            t(" "),
            ea("a", &[("href", "https://e.example/")], vec![]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&[
            "[logo][1] [2]",
            "",
            "Links:",
            "[1] https://i.example/",
            "[2] https://e.example/"
        ])
    );
}

#[test]
fn link_number_stays_on_the_last_word_when_wrapping() {
    let doc = body(vec![e(
        "p",
        vec![t("aaaa "), a("https://x.example/", "bbbb cccc"), t(" dddd")],
    )]);
    let out = render_w(&doc, 12);
    assert!(out.starts_with("aaaa bbbb\ncccc[1] dddd\n"), "{out}");
}

#[test]
fn links_in_table_cells_and_lists() {
    let doc = body(vec![
        e("ul", vec![e("li", vec![a("https://l.example/", "item")])]),
        e(
            "table",
            vec![e(
                "tbody",
                vec![e(
                    "tr",
                    vec![
                        e("td", vec![a("https://t.example/", "cell")]),
                        e("td", vec![a("https://l.example/", "dup")]),
                    ],
                )],
            )],
        ),
    ]);
    assert_eq!(
        render(&doc),
        lines(&[
            "* item[1]",
            "",
            "cell[2] | dup[1]",
            "",
            "Links:",
            "[1] https://l.example/",
            "[2] https://t.example/"
        ])
    );
}
