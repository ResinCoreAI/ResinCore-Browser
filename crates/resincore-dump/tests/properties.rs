//! Property tests, deep trees, limits and `write_tree` (phase-1 design §9.5, §14.3 row J).

mod common;

use common::*;
use resincore_dom::{Document, Namespace};
use resincore_dump::{TextOptions, write_tree};

/// SplitMix64: small, fixed-seed PRNG for reproducible tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

const SYLLABLES: &[&str] = &[
    "a",
    "bc",
    "def",
    "ghij",
    "kl",
    "mnop",
    "qrs",
    "tu",
    "vwxyz",
    "ก",
    "ที่",
    "นี่",
    "น้ำ",
    "ภาษา",
    "ไทย",
    "สุข",
    "เก็ต",
    "日本",
    "é",
];

fn word(rng: &mut Rng, breaks: bool) -> String {
    let n = if rng.below(10) == 0 {
        8 + rng.below(12)
    } else {
        1 + rng.below(4)
    };
    let mut w = String::new();
    for _ in 0..n {
        w.push_str(rng.pick(SYLLABLES));
        if breaks && rng.below(8) == 0 {
            w.push('\u{200B}');
        }
        if rng.below(20) == 0 {
            w.push('\u{A0}');
        }
    }
    w
}

fn text(rng: &mut Rng, breaks: bool) -> String {
    let ws = [" ", "  ", "\n", "\t", " \n "];
    let mut s = String::new();
    if rng.below(2) == 0 {
        s.push_str(rng.pick(&ws));
    }
    for i in 0..1 + rng.below(12) {
        if i > 0 {
            s.push_str(rng.pick(&ws));
        }
        s.push_str(&word(rng, breaks));
    }
    if rng.below(2) == 0 {
        s.push_str(rng.pick(&ws));
    }
    s
}

/// Random content of depth at most `depth`. Tables have short single-word cells so that they
/// fit at width 80 as well as with wrapping off; `hr` is left out (its length depends on
/// the width by design).
fn content(rng: &mut Rng, depth: u32, breaks: bool) -> Vec<N> {
    let mut out = Vec::new();
    for _ in 0..1 + rng.below(5) {
        let leaf = depth == 0 || rng.below(3) == 0;
        if leaf {
            match rng.below(8) {
                0 => out.push(e("br", vec![])),
                1 if breaks => out.push(e("wbr", vec![])),
                2 => out.push(ea("img", &[("alt", &text(rng, false))], vec![])),
                _ => out.push(N::T(text(rng, breaks))),
            }
            continue;
        }
        let kids = content(rng, depth - 1, breaks);
        let node = match rng.below(17) {
            0 => e("p", kids),
            1 => e("div", kids),
            2 => e("span", kids),
            3 => e("b", kids),
            4 => e("h2", kids),
            5 => e("blockquote", kids),
            6 => e(
                "ul",
                vec![e("li", kids), e("li", vec![N::T(text(rng, breaks))])],
            ),
            7 => e("ol", vec![e("li", kids)]),
            8 => {
                let href = format!("https://example.com/{}", rng.below(5));
                ea("a", &[("href", &href)], kids)
            }
            9 => e("pre", vec![N::T(text(rng, false))]),
            10 => e(
                "dl",
                vec![e("dt", kids), e("dd", vec![N::T(text(rng, breaks))])],
            ),
            11 => e("q", kids),
            12 => e("sup", kids),
            13 => {
                let cell =
                    |rng: &mut Rng| e("td", vec![N::T(SYLLABLES[rng.below(9) as usize].repeat(2))]);
                let rows = (0..1 + rng.below(3))
                    .map(|_| e("tr", (0..1 + rng.below(3)).map(|_| cell(rng)).collect()))
                    .collect();
                e("table", vec![e("tbody", rows)])
            }
            // A block in a cell: one cell per line at every width.
            14 => e(
                "table",
                vec![e(
                    "tr",
                    vec![e("td", vec![e("p", kids)]), e("td", vec![t("x")])],
                )],
            ),
            15 => e("button", kids),
            _ => e("my-element", kids),
        };
        out.push(node);
    }
    out
}

/// Remove `>` quote marks at line starts and collapse whitespace.
fn normalize(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let rest = line.trim_start_matches(['>', ' ']);
        for w in rest.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(w);
        }
    }
    out
}

#[test]
fn width_zero_equals_width_80_after_collapsing_whitespace() {
    for seed in 0..400u64 {
        let mut rng = Rng(seed);
        let doc = body(content(&mut rng, 5, false));
        let narrow = render_w(&doc, 80);
        let wide = render_w(&doc, 0);
        assert_eq!(
            normalize(&narrow),
            normalize(&wide),
            "seed {seed}\n{narrow}"
        );
    }
}

#[test]
fn breaking_never_loses_or_duplicates_text() {
    // With U+200B and <wbr> a break adds a line end where there was no space, so compare
    // with all whitespace (and the `>` and `|` marks of quotes and grids, which a narrow
    // width turns into stacked cells) removed; narrow widths force many breaks.
    let strip = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '>' && *c != '|')
            .collect()
    };
    for seed in 0..300u64 {
        let mut rng = Rng(1000 + seed);
        let doc = body(content(&mut rng, 4, true));
        let wide = strip(&render_w(&doc, 0));
        for width in [80, 30, 7] {
            let out = render_w(&doc, width);
            assert_eq!(strip(&out), wide, "seed {seed} width {width}\n{out}");
        }
    }
}

/// Arbitrary trees: any element (role table names, foreign elements, unknown names) in any
/// place, odd attributes, control characters in text.
fn chaos(rng: &mut Rng, depth: u32) -> Vec<N> {
    const NAMES: &[&str] = &[
        "p",
        "div",
        "span",
        "a",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "table",
        "caption",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "td",
        "th",
        "pre",
        "textarea",
        "blockquote",
        "h1",
        "h6",
        "hr",
        "br",
        "wbr",
        "img",
        "input",
        "button",
        "select",
        "option",
        "optgroup",
        "q",
        "sup",
        "sub",
        "title",
        "head",
        "script",
        "template",
        "noscript",
        "dialog",
        "object",
        "video",
        "canvas",
        "audio",
        "iframe",
        "form",
        "base",
        "x-y",
        "colgroup",
        "col",
    ];
    const ATTRS: &[(&str, &str)] = &[
        ("href", "javascript:x"),
        ("href", "../a b"),
        ("href", ""),
        ("href", "https://example.com/\x1B"),
        ("type", "checkbox"),
        ("type", "submit"),
        ("type", "hidden"),
        ("type", "password"),
        ("value", "-99999999999"),
        ("value", "\x07v"),
        ("start", "2147483647"),
        ("start", "-5"),
        ("reversed", ""),
        ("checked", ""),
        ("selected", ""),
        ("hidden", ""),
        ("open", ""),
        ("alt", ""),
        ("alt", " \u{200B} "),
        ("colspan", "1000"),
    ];
    const TEXTS: &[&str] = &[
        "",
        " ",
        "word",
        "ที่นี่",
        "\u{200B}",
        "\u{A0}",
        "a\x1Bb",
        "\r\n\t",
        "日本語",
        "\u{301}",
        "long-unbreakable-run-of-characters-that-overflows",
    ];
    let mut out = Vec::new();
    for _ in 0..rng.below(5) {
        if depth == 0 || rng.below(3) == 0 {
            out.push(N::T((*rng.pick(TEXTS)).to_owned()));
            continue;
        }
        let name = *rng.pick(NAMES);
        let attrs: Vec<(&'static str, String)> = (0..rng.below(3))
            .map(|_| {
                let (k, v) = *rng.pick(ATTRS);
                (k, v.to_owned())
            })
            .collect();
        let kids = chaos(rng, depth - 1);
        out.push(match rng.below(12) {
            0 => N::F(Namespace::Svg, "svg", kids),
            1 => N::F(Namespace::MathMl, "math", kids),
            _ => N::E(name, attrs, kids),
        });
    }
    out
}

#[test]
fn random_trees_render_without_panic() {
    for seed in 0..1500u64 {
        let mut rng = Rng(9000 + seed);
        let doc = body(chaos(&mut rng, 7));
        let width = [0u16, 1, 2, 5, 13, 80, 200][(seed % 7) as usize];
        let opts = TextOptions {
            width,
            max_output_bytes: if seed % 5 == 0 { 64 } else { 1 << 20 },
            max_depth: if seed % 11 == 0 { 3 } else { 4096 },
            scripting: seed % 2 == 0,
            ..TextOptions::default()
        };
        let (out, stats) = render_opts(&doc, &opts);
        assert!(stats.bytes <= opts.max_output_bytes);
        assert!(out.is_empty() || out.ends_with('\n'));
        assert!(
            !out.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "seed {seed}: {out:?}"
        );
        assert_eq!(render_opts(&doc, &opts).0, out, "seed {seed}");
    }
}

#[test]
fn wrapped_lines_fit_unless_a_run_cannot_break() {
    for seed in 0..200u64 {
        let mut rng = Rng(5000 + seed);
        let doc = body(vec![e("p", vec![N::T(text(&mut rng, false))])]);
        for line in render_w(&doc, 20).lines() {
            if resincore_dump::display_width(line) > 20 {
                assert!(!line.contains(' '), "seed {seed}: {line:?}");
            }
        }
    }
}

// ---------------------------------------------------------------- deep trees

/// A chain of `depth` elements cycling through `names`, with text at every level.
fn deep(depth: usize, names: &[&str]) -> Document {
    let mut doc = Document::new();
    let root = doc.root();
    let mut parent = root;
    for i in 0..depth {
        let atom = doc.intern(names[i % names.len()]).unwrap();
        let el = doc.create_element(Namespace::Html, atom).unwrap();
        doc.append_child(parent, el).unwrap();
        if i % 7 == 0 {
            let tx = doc.create_text("w ").unwrap();
            doc.append_child(el, tx).unwrap();
        }
        parent = el;
    }
    let tx = doc.create_text("bottom").unwrap();
    doc.append_child(parent, tx).unwrap();
    doc
}

/// Run `f` on a thread with a small stack: recursion over tree depth would overflow it.
fn small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn tree_512_deep_does_not_overflow_the_stack() {
    small_stack(|| {
        let names = [
            "div",
            "span",
            "blockquote",
            "ul",
            "li",
            "ol",
            "li",
            "table",
            "tr",
            "td",
            "p",
            "a",
            "dl",
            "dd",
            "b",
            "h3",
            "pre",
            "q",
            "section",
        ];
        let doc = deep(512, &names);
        for width in [80, 0] {
            let (out, stats) = render_opts(
                &doc,
                &TextOptions {
                    width,
                    ..TextOptions::default()
                },
            );
            assert!(out.contains("bottom"));
            assert!(!stats.truncated);
        }
        let mut tree = Vec::new();
        write_tree(&doc, &mut tree).unwrap();
        assert!(String::from_utf8(tree).unwrap().contains("\"bottom\""));
    });
}

#[test]
fn very_deep_tree_is_cut_at_max_depth() {
    small_stack(|| {
        let doc = deep(20_000, &["span", "div", "blockquote", "em"]);
        let (out, stats) = render_opts(&doc, &TextOptions::default());
        assert!(stats.truncated);
        assert!(!out.contains("bottom"));
        let (out, stats) = render_opts(
            &doc,
            &TextOptions {
                max_depth: 30_000,
                width: 0,
                ..TextOptions::default()
            },
        );
        assert!(!stats.truncated);
        assert!(out.contains("bottom"));
        drop(doc);
    });
}

// ---------------------------------------------------------------- limits and stats

#[test]
fn output_limit_stops_at_a_line_boundary() {
    let paras: Vec<N> = (0..100)
        .map(|i| e("p", vec![N::T(format!("paragraph number {i}"))]))
        .collect();
    let doc = body(paras);
    let (full, stats) = render_opts(&doc, &TextOptions::default());
    assert!(!stats.truncated);
    assert_eq!(stats.lines, 199);
    let (out, stats) = render_opts(
        &doc,
        &TextOptions {
            max_output_bytes: 100,
            ..TextOptions::default()
        },
    );
    assert!(stats.truncated);
    assert!(stats.bytes <= 100);
    assert!(out.ends_with('\n'));
    assert!(full.starts_with(&out));
}

#[test]
fn output_limit_bounds_one_huge_word_and_table() {
    let huge = "x".repeat(10_000);
    let doc = body(vec![
        e(
            "table",
            vec![e("tr", vec![e("td", vec![N::T(huge.clone())])])],
        ),
        e("p", vec![N::T(huge)]),
    ]);
    let (_, stats) = render_opts(
        &doc,
        &TextOptions {
            max_output_bytes: 1000,
            ..TextOptions::default()
        },
    );
    assert!(stats.truncated);
    assert!(stats.bytes <= 1000);
}

#[test]
fn write_tree_matches_dom_debug() {
    let doc = page(
        vec![e("title", vec![t("T")])],
        vec![ea("p", &[("class", "c")], vec![t("x")])],
    );
    let mut expected = String::new();
    resincore_dom::debug::write_html5lib_tree(&doc, doc.root(), &mut expected).unwrap();
    let mut out = Vec::new();
    write_tree(&doc, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), expected);
    assert!(expected.starts_with("| <!DOCTYPE html>\n| <html>\n"));
}

#[test]
fn write_errors_are_returned() {
    struct Failing;
    impl std::io::Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let doc = body(vec![e("p", vec![t("x")])]);
    assert!(resincore_dump::render_text(&doc, &TextOptions::default(), &mut Failing).is_err());
    assert!(write_tree(&doc, &mut Failing).is_err());
}
