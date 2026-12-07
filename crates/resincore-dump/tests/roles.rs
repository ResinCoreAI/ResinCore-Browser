//! One test (or a few) per row of the role table, phase-1 design §9.2.

mod common;

use common::*;
use resincore_dom::Namespace;
use resincore_dump::TextOptions;

// ---------------------------------------------------------------- hidden

#[test]
fn hidden_head_script_style_template() {
    let doc = page(
        vec![
            ea("meta", &[("charset", "utf-8")], vec![]),
            e("style", vec![t("body { color: red }")]),
            e("script", vec![t("var x = 1;")]),
            ea("link", &[("rel", "stylesheet"), ("href", "a.css")], vec![]),
        ],
        vec![
            e("p", vec![t("one")]),
            e("script", vec![t("alert(1)")]),
            e("style", vec![t("p {}")]),
            e("template", vec![e("p", vec![t("template child")])]),
            e("p", vec![t("two")]),
        ],
    );
    assert_eq!(render(&doc), lines(&["one", "", "two"]));
}

#[test]
fn hidden_template_contents() {
    let mut doc = body(vec![e("p", vec![t("shown")])]);
    // Real template contents live in a fragment, not in the children.
    let tpl_atom = doc.intern("template").unwrap();
    let tpl = doc.create_element(Namespace::Html, tpl_atom).unwrap();
    let frag = doc.create_fragment().unwrap();
    let text = doc.create_text("secret").unwrap();
    doc.append_child(frag, text).unwrap();
    doc.set_template_contents(tpl, frag).unwrap();
    let body_id = doc
        .get(doc.root())
        .unwrap()
        .descendants()
        .find(|n| n.local_name() == "body")
        .unwrap()
        .id();
    doc.append_child(body_id, tpl).unwrap();
    assert_eq!(render(&doc), lines(&["shown"]));
}

#[test]
fn hidden_noscript_only_when_scripting() {
    let doc = body(vec![
        e("p", vec![t("a")]),
        e("noscript", vec![e("p", vec![t("enable JS")])]),
    ]);
    assert_eq!(render(&doc), lines(&["a", "", "enable JS"]));
    let (out, _) = render_opts(
        &doc,
        &TextOptions {
            scripting: true,
            ..TextOptions::default()
        },
    );
    assert_eq!(out, lines(&["a"]));
}

#[test]
fn hidden_attribute_input_datalist_dialog() {
    let doc = body(vec![e(
        "p",
        vec![
            t("a "),
            ea("span", &[("hidden", "")], vec![t("HIDDEN")]),
            ea("input", &[("type", "HiDdEn"), ("value", "tok")], vec![]),
            e("datalist", vec![e("option", vec![t("opt")])]),
            e("dialog", vec![t("closed dialog")]),
            ea("dialog", &[("open", "")], vec![t("open dialog")]),
            t(" b"),
        ],
    )]);
    assert_eq!(render(&doc), lines(&["a open dialog b"]));
}

#[test]
fn hidden_comments_and_doctype() {
    let doc = body(vec![e("p", vec![t("a"), N::C("comment"), t("b")])]);
    assert_eq!(render(&doc), lines(&["ab"]));
}

// ---------------------------------------------------------------- title

#[test]
fn title_first_line_with_rule() {
    let doc = page(
        vec![e("title", vec![t("  Hello \n World ")])],
        vec![e("p", vec![t("text")])],
    );
    assert_eq!(
        render(&doc),
        lines(&["Hello World", "===========", "", "text"])
    );
}

#[test]
fn title_rule_uses_display_width() {
    let doc = page(vec![e("title", vec![t("ข่าวไทย 日本")])], vec![]);
    // ข ่ า ว ไ ท ย = 6 columns, space, 日本 = 4.
    assert_eq!(render(&doc), lines(&["ข่าวไทย 日本", "==========="]));
}

#[test]
fn title_only_first_and_not_svg() {
    let doc = page(
        vec![],
        vec![
            svg("svg", vec![svg("title", vec![t("svg title")])]),
            e("title", vec![t("Real")]),
            e("p", vec![t("x")]),
            e("title", vec![t("Second")]),
        ],
    );
    assert_eq!(render(&doc), lines(&["Real", "====", "", "[svg]", "", "x"]));
}

#[test]
fn title_empty_prints_nothing() {
    let doc = page(vec![e("title", vec![t("   ")])], vec![e("p", vec![t("x")])]);
    assert_eq!(render(&doc), lines(&["x"]));
}

// ---------------------------------------------------------------- block

#[test]
fn block_elements_one_blank_line() {
    let names = [
        "p",
        "div",
        "section",
        "article",
        "main",
        "header",
        "footer",
        "nav",
        "aside",
        "address",
        "figure",
        "figcaption",
        "form",
        "fieldset",
        "details",
        "summary",
        "center",
    ];
    for name in names {
        let doc = body(vec![t("before"), e(name, vec![t("inside")]), t("after")]);
        assert_eq!(
            render(&doc),
            lines(&["before", "", "inside", "", "after"]),
            "{name}"
        );
    }
}

#[test]
fn block_nested_never_more_than_one_blank() {
    let doc = body(vec![
        e("div", vec![e("div", vec![e("p", vec![t("a")])])]),
        e("section", vec![e("article", vec![e("p", vec![t("b")])])]),
        e("p", vec![]),
        e("p", vec![t("   ")]),
        e("p", vec![t("c")]),
    ]);
    assert_eq!(render(&doc), lines(&["a", "", "b", "", "c"]));
}

#[test]
fn block_unknown_element_with_block_child() {
    let doc = body(vec![
        t("x"),
        e("my-widget", vec![e("p", vec![t("para")])]),
        t("y "),
        e("my-inline", vec![t("inline")]),
        t(" z"),
    ]);
    assert_eq!(render(&doc), lines(&["x", "", "para", "", "y inline z"]));
}

#[test]
fn block_whitespace_trimmed_and_collapsed() {
    let doc = body(vec![e(
        "p",
        vec![
            t("  \n  Hello   "),
            e("b", vec![t(" big ")]),
            t("\t world \n"),
        ],
    )]);
    assert_eq!(render(&doc), lines(&["Hello big world"]));
}

#[test]
fn block_nbsp_not_collapsed_not_a_break() {
    let doc = body(vec![e("p", vec![t("a\u{A0}\u{A0}b c\u{A0}d")])]);
    assert_eq!(render(&doc), lines(&["a\u{A0}\u{A0}b c\u{A0}d"]));
    assert_eq!(render_w(&doc, 4), lines(&["a\u{A0}\u{A0}b", "c\u{A0}d"]));
}

// ---------------------------------------------------------------- heading

#[test]
fn headings_hash_prefix_and_blank_lines() {
    let doc = body(vec![
        t("intro"),
        e("h1", vec![t("One")]),
        e("h2", vec![t("Two")]),
        e("h3", vec![t("Three")]),
        e("h4", vec![t("Four")]),
        e("h5", vec![t("Five")]),
        e("h6", vec![t(" Six ")]),
        t("outro"),
    ]);
    assert_eq!(
        render(&doc),
        lines(&[
            "intro",
            "",
            "# One",
            "",
            "## Two",
            "",
            "### Three",
            "",
            "#### Four",
            "",
            "##### Five",
            "",
            "###### Six",
            "",
            "outro"
        ])
    );
}

#[test]
fn heading_empty_prints_nothing_and_wraps() {
    let doc = body(vec![e("h2", vec![]), e("h2", vec![t("aaaa bbbb cccc")])]);
    assert_eq!(render_w(&doc, 10), lines(&["## aaaa", "bbbb cccc"]));
}

// ---------------------------------------------------------------- lists

#[test]
fn list_bullets_and_numbers() {
    let doc = body(vec![
        e("ul", vec![e("li", vec![t("a")]), e("li", vec![t("b")])]),
        e("ol", vec![e("li", vec![t("one")]), e("li", vec![t("two")])]),
        e("menu", vec![e("li", vec![t("m")])]),
    ]);
    assert_eq!(
        render(&doc),
        lines(&["* a", "* b", "", "1. one", "2. two", "", "* m"])
    );
}

#[test]
fn list_ol_start_reversed_value() {
    let doc = body(vec![
        ea(
            "ol",
            &[("start", "5")],
            vec![
                e("li", vec![t("five")]),
                ea("li", &[("value", "10")], vec![t("ten")]),
                e("li", vec![t("eleven")]),
            ],
        ),
        ea(
            "ol",
            &[("reversed", "")],
            vec![
                e("li", vec![t("c")]),
                e("li", vec![t("b")]),
                e("li", vec![t("a")]),
            ],
        ),
        ea(
            "ol",
            &[("reversed", ""), ("start", "10")],
            vec![e("li", vec![t("x")]), e("li", vec![t("y")])],
        ),
        ea("ol", &[("start", "bogus")], vec![e("li", vec![t("z")])]),
    ]);
    assert_eq!(
        render(&doc),
        lines(&[
            "5. five",
            "10. ten",
            "11. eleven",
            "",
            "3. c",
            "2. b",
            "1. a",
            "",
            "10. x",
            "9. y",
            "",
            "1. z"
        ])
    );
}

#[test]
fn list_nested_indent_two_per_level() {
    let doc = body(vec![e(
        "ul",
        vec![
            e(
                "li",
                vec![
                    t("a"),
                    e(
                        "ul",
                        vec![e(
                            "li",
                            vec![t("a1"), e("ol", vec![e("li", vec![t("deep")])])],
                        )],
                    ),
                    t("after"),
                ],
            ),
            e("li", vec![t("b")]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["* a", "  * a1", "    1. deep", "  after", "* b"])
    );
}

#[test]
fn list_ol_nested_in_ol() {
    let doc = body(vec![e(
        "ol",
        vec![e("li", vec![t("x"), e("ol", vec![e("li", vec![t("y")])])])],
    )]);
    assert_eq!(render(&doc), lines(&["1. x", "  1. y"]));
}

#[test]
fn list_item_wraps_with_hanging_indent() {
    let doc = body(vec![e("ul", vec![e("li", vec![t("aaaa bbbb cccc dddd")])])]);
    assert_eq!(render_w(&doc, 11), lines(&["* aaaa bbbb", "  cccc dddd"]));
}

#[test]
fn list_definition() {
    let doc = body(vec![e(
        "dl",
        vec![
            e("dt", vec![t("Term")]),
            e("dd", vec![t("Definition text")]),
            e("dt", vec![t("Other")]),
            e("dd", vec![t("More")]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["Term", "    Definition text", "Other", "    More"])
    );
}

// ---------------------------------------------------------------- quote / pre

#[test]
fn blockquote_prefixes_every_line() {
    let doc = body(vec![
        e("p", vec![t("before")]),
        e(
            "blockquote",
            vec![
                e("p", vec![t("aaaa bbbb cccc")]),
                e("p", vec![t("second")]),
                e("blockquote", vec![t("nested")]),
            ],
        ),
        e("p", vec![t("after")]),
    ]);
    assert_eq!(
        render_w(&doc, 11),
        lines(&[
            "before",
            "",
            "> aaaa bbbb",
            "> cccc",
            ">",
            "> second",
            ">",
            "> > nested",
            "",
            "after"
        ])
    );
}

#[test]
fn pre_family_keeps_whitespace_and_does_not_wrap() {
    for name in ["pre", "listing", "xmp", "plaintext"] {
        let doc = body(vec![
            t("x"),
            e(name, vec![t("  a   b\n\n    c d e f g h i j k l\n")]),
            t("y"),
        ]);
        assert_eq!(
            render_w(&doc, 10),
            lines(&["x", "", "  a   b", "", "    c d e f g h i j k l", "", "y"]),
            "{name}"
        );
    }
}

#[test]
fn pre_with_inline_markup_and_quote() {
    let doc = body(vec![e(
        "blockquote",
        vec![e("pre", vec![e("b", vec![t("int")]), t(" x;\n  y;")])],
    )]);
    assert_eq!(render(&doc), lines(&["> int x;", ">   y;"]));
}

#[test]
fn textarea_keeps_whitespace() {
    let doc = body(vec![
        e("textarea", vec![t("line 1\n  line 2")]),
        e("textarea", vec![]),
    ]);
    assert_eq!(render(&doc), lines(&["line 1", "  line 2", "", "[_____]"]));
}

// ---------------------------------------------------------------- rule / breaks

#[test]
fn hr_spans_width_or_40() {
    let doc = body(vec![t("a"), e("hr", vec![]), t("b")]);
    let rule80 = "-".repeat(80);
    assert_eq!(render(&doc), lines(&["a", "", &rule80, "", "b"]));
    let rule40 = "-".repeat(40);
    assert_eq!(render_w(&doc, 0), lines(&["a", "", &rule40, "", "b"]));
    let quoted = body(vec![e("blockquote", vec![e("hr", vec![])])]);
    assert_eq!(render_w(&quoted, 10), lines(&["> --------"]));
}

#[test]
fn br_breaks_lines() {
    let doc = body(vec![e(
        "p",
        vec![
            t("line one"),
            e("br", vec![]),
            t("line two "),
            e("br", vec![]),
            e("br", vec![]),
            t("line four"),
            e("br", vec![]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["line one", "line two", "", "line four"])
    );
}

#[test]
fn wbr_is_a_break_opportunity_only() {
    let doc = body(vec![e(
        "p",
        vec![t("super"), e("wbr", vec![]), t("califragilistic")],
    )]);
    assert_eq!(render(&doc), lines(&["supercalifragilistic"]));
    assert_eq!(render_w(&doc, 10), lines(&["super", "califragilistic"]));
}

#[test]
fn zero_width_space_is_a_break_opportunity() {
    let doc = body(vec![e("p", vec![t("ภาษาไทย\u{200B}ทดสอบ")])]);
    assert_eq!(render(&doc), lines(&["ภาษาไทย\u{200B}ทดสอบ"]));
    assert_eq!(render_w(&doc, 6), lines(&["ภาษาไทย\u{200B}", "ทดสอบ"]));
}

#[test]
fn thai_run_without_breaks_overflows_on_its_own_line() {
    let long = "การทดสอบภาษาไทยที่ไม่มีช่องว่างเลย";
    let text = format!("สั้น {long} จบ");
    let doc = body(vec![e("p", vec![t(&text)])]);
    assert_eq!(render_w(&doc, 10), lines(&["สั้น", long, "จบ"]));
}

// ---------------------------------------------------------------- link (see also links.rs)

#[test]
fn link_text_then_number() {
    let doc = body(vec![e(
        "p",
        vec![
            t("Read "),
            ea("a", &[("href", "https://example.com/")], vec![t("this ")]),
            t("now. "),
            e("a", vec![t("no href")]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&[
            "Read this[1] now. no href",
            "",
            "Links:",
            "[1] https://example.com/"
        ])
    );
}

// ---------------------------------------------------------------- images and media

#[test]
fn images() {
    let doc = body(vec![e(
        "p",
        vec![
            ea("img", &[("src", "a.png"), ("alt", "A  cat")], vec![]),
            t(" "),
            ea("img", &[("src", "b.png")], vec![]),
            t(" "),
            ea("img", &[("src", "spacer.gif"), ("alt", "")], vec![]),
            t("end"),
        ],
    )]);
    assert_eq!(render(&doc), lines(&["[A cat] [image] end"]));
}

#[test]
fn media_placeholders() {
    let doc = body(vec![e(
        "p",
        vec![
            svg("svg", vec![svg("text", vec![t("svg text")])]),
            t(" "),
            e("audio", vec![t("fallback audio")]),
            t(" "),
            e("iframe", vec![t("<p>raw</p>")]),
            t(" "),
            e("canvas", vec![]),
            t(" "),
            e(
                "video",
                vec![ea("source", &[("src", "v.mp4")], vec![]), t(" ")],
            ),
            t(" "),
            e("object", vec![ea("param", &[("name", "x")], vec![])]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["[svg] [audio] [iframe] [canvas] [video] [object]"])
    );
}

#[test]
fn media_fallback_content() {
    let doc = body(vec![e(
        "p",
        vec![
            e("canvas", vec![t("A chart")]),
            t(" / "),
            e(
                "video",
                vec![
                    ea("source", &[("src", "v.mp4")], vec![]),
                    t("Your browser has no video"),
                ],
            ),
            t(" / "),
            e(
                "object",
                vec![
                    ea("param", &[("name", "x")], vec![]),
                    ea("img", &[("alt", "poster")], vec![]),
                ],
            ),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["A chart / Your browser has no video / [poster]"])
    );
}

// ---------------------------------------------------------------- form controls

#[test]
fn form_inputs() {
    let doc = body(vec![e(
        "form",
        vec![
            ea("input", &[("name", "q")], vec![]),
            t(" "),
            ea(
                "input",
                &[("type", "text"), ("value", "  hello  world ")],
                vec![],
            ),
            t(" "),
            ea("input", &[("type", "checkbox")], vec![]),
            ea("input", &[("type", "checkbox"), ("checked", "")], vec![]),
            t(" "),
            ea("input", &[("type", "radio")], vec![]),
            ea("input", &[("type", "RADIO"), ("checked", "")], vec![]),
            t(" "),
            ea(
                "input",
                &[("type", "password"), ("value", "secret")],
                vec![],
            ),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["[_____] [hello world] [ ][x] ( )(*) [******]"])
    );
}

#[test]
fn form_buttons() {
    let doc = body(vec![e(
        "p",
        vec![
            e(
                "button",
                vec![t("  Send  "), e("b", vec![t("now")]), t(" ")],
            ),
            t(" "),
            ea("input", &[("type", "submit")], vec![]),
            t(" "),
            ea("input", &[("type", "submit"), ("value", "Go")], vec![]),
            t(" "),
            ea("input", &[("type", "reset")], vec![]),
            t(" "),
            ea("input", &[("type", "image"), ("alt", "Search")], vec![]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["[ Send now ] [ Submit ] [ Go ] [ Reset ] [ Search ]"])
    );
}

#[test]
fn form_select() {
    let doc = body(vec![e(
        "p",
        vec![
            e(
                "select",
                vec![
                    e("option", vec![t("First")]),
                    ea("option", &[("selected", "")], vec![t(" Second  choice ")]),
                ],
            ),
            t(" "),
            e(
                "select",
                vec![e(
                    "optgroup",
                    vec![e("option", vec![t("Only")]), e("option", vec![t("Other")])],
                )],
            ),
            t(" "),
            e(
                "select",
                vec![ea(
                    "option",
                    &[("label", "Lbl"), ("selected", "")],
                    vec![t("txt")],
                )],
            ),
            t(" "),
            e("select", vec![]),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["[Second choice ▾] [Only ▾] [Lbl ▾] [▾]"])
    );
}

// ---------------------------------------------------------------- inline

#[test]
fn inline_elements_add_nothing() {
    let doc = body(vec![e(
        "p",
        vec![
            e("span", vec![t("a")]),
            e("b", vec![t("b")]),
            e("i", vec![t("c")]),
            t(" "),
            e("em", vec![t("d")]),
            e("strong", vec![t("e")]),
            e("code", vec![t("f")]),
            e("font", vec![t("g")]),
        ],
    )]);
    assert_eq!(render(&doc), lines(&["abc defg"]));
}

#[test]
fn inline_q_sup_sub() {
    let doc = body(vec![e(
        "p",
        vec![
            t("He said "),
            e("q", vec![t(" hi there ")]),
            t(" to x"),
            e("sup", vec![t("2")]),
            t(" and H"),
            e("sub", vec![t("2")]),
            t("O"),
        ],
    )]);
    assert_eq!(
        render(&doc),
        lines(&["He said \"hi there\" to x^2 and H_2O"])
    );
}

#[test]
fn foreign_math_is_inline_text() {
    let doc = body(vec![e(
        "p",
        vec![
            t("x = "),
            N::F(
                Namespace::MathMl,
                "math",
                vec![N::F(Namespace::MathMl, "mi", vec![t("y")])],
            ),
        ],
    )]);
    assert_eq!(render(&doc), lines(&["x = y"]));
}

// ---------------------------------------------------------------- output hygiene

#[test]
fn control_characters_never_reach_the_terminal() {
    let doc = page(
        vec![e("title", vec![t("T\x1B]0;evil\x07")])],
        vec![
            e("p", vec![t("a\x1B[2Jb\u{9B}c")]),
            e("pre", vec![t("x\x1B[31my\r\n")]),
            ea("a", &[("href", "not a url\x1B[0m")], vec![t("l")]),
        ],
    );
    let out = render(&doc);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
    assert!(out.contains("a[2Jbc"));
}

#[test]
fn empty_document() {
    let doc = resincore_dom::Document::new();
    let (out, stats) = render_opts(&doc, &TextOptions::default());
    assert_eq!(out, "");
    assert_eq!(stats.lines, 0);
    assert!(!stats.truncated);
}
