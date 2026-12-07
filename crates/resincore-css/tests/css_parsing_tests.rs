//! css-parsing-tests (phase-2 design §4, §14 row C).
//!
//! - One `#[test]` per `.json` file; `file_list_matches_folder` fails on an unregistered file.
//! - A case is `(file, index of the pair)` with id `<file>#<index>`.
//! - Syntax files: the flat component-value tree is converted to the upstream JSON form and
//!   compared structurally; numbers compare with a relative tolerance of 1e-6. Tokenizer
//!   errors `eof-in-string` / `eof-in-url` are shown inline (after the last token) in
//!   `component_value_list.json`, as upstream does. `unicode-range` tokens are enabled.
//! - Colour files: the result is compared numerically with the expected serialization
//!   (channels within 0.01, alpha within 0.0025, i.e. below one 8-bit step).
//! - Skip list: `tests/expectations/css-parsing-tests.skip` (must be empty).

use std::path::PathBuf;

use resincore_css::color::{Color, parse_color};
use resincore_css::syntax::{
    self, BlockKind, Item, Node, Parsed, SyntaxError, Token, TokenError, siblings,
};
use resincore_testutil::expect::{Expectations, Report};
use resincore_testutil::json::{self, Value};

macro_rules! cpt_files {
    ($($test:ident => $file:literal,)*) => {
        $(
            #[test]
            fn $test() {
                run_file($file);
            }
        )*
        /// Files run by this suite.
        const FILES: &[&str] = &[$($file),*];
    };
}

cpt_files! {
    an_plus_b => "An+B.json",
    blocks_contents => "blocks_contents.json",
    color_hexadecimal_3 => "color_hexadecimal_3.json",
    color_hexadecimal_4 => "color_hexadecimal_4.json",
    color_hsl_3 => "color_hsl_3.json",
    color_hsl_4 => "color_hsl_4.json",
    color_hwb_4 => "color_hwb_4.json",
    color_keywords_3 => "color_keywords_3.json",
    color_keywords_4 => "color_keywords_4.json",
    component_value_list => "component_value_list.json",
    declaration_list => "declaration_list.json",
    one_component_value => "one_component_value.json",
    one_declaration => "one_declaration.json",
    one_rule => "one_rule.json",
    rule_list => "rule_list.json",
    stylesheet => "stylesheet.json",
}

/// Files in the folder that are deliberately not run, with the reason.
const NOT_RUN: &[(&str, &str)] = &[
    (
        "stylesheet_bytes.json",
        "byte-stream decoding is the caller's job (resincore-encoding); parse_stylesheet takes &str",
    ),
    (
        "color_function_4.json",
        "color() with predefined colour spaces is outside phase 2 (sRGB keywords, hex, rgb/hsl/hwb only)",
    ),
    (
        "color_functions_5.json",
        "CSS Color 5 (device-cmyk, relative colours) is outside phase 2",
    ),
    (
        "color_lab_4.json",
        "lab() is a non-sRGB space, outside phase 2",
    ),
    (
        "color_lch_4.json",
        "lch() is a non-sRGB space, outside phase 2",
    ),
    (
        "color_oklab_4.json",
        "oklab() is a non-sRGB space, outside phase 2",
    ),
    (
        "color_oklch_4.json",
        "oklch() is a non-sRGB space, outside phase 2",
    ),
];

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/css-parsing-tests")
}

fn skip_list() -> Expectations {
    Expectations::load(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expectations/css-parsing-tests.skip"),
    )
}

#[test]
fn file_list_matches_folder() {
    let mut on_disk: Vec<String> = std::fs::read_dir(data_dir())
        .expect("css-parsing-tests folder")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    on_disk.sort();
    let mut known: Vec<String> = FILES
        .iter()
        .map(|s| s.to_string())
        .chain(NOT_RUN.iter().map(|(f, _)| f.to_string()))
        .collect();
    known.sort();
    assert_eq!(
        on_disk, known,
        "register new .json files in tests/css_parsing_tests.rs (FILES or NOT_RUN)"
    );
}

/// Phase 2 row C: the css-parsing-tests skip list is empty.
#[test]
fn budget() {
    let exp = skip_list();
    assert_eq!(exp.len(), 0, "css-parsing-tests.skip must be empty");
}

/// The comparison is not vacuous: a near-miss expectation fails.
#[test]
fn comparator_detects_differences() {
    let good =
        from_json(&json::parse(r#"[["ident", "a"], " ", ["number", "1", 1, "integer"]]"#).unwrap())
            .unwrap();
    let bad =
        from_json(&json::parse(r#"[["ident", "a"], " ", ["number", "1", 1, "number"]]"#).unwrap())
            .unwrap();
    let got = run_syntax("component_value_list.json", "a 1");
    assert_eq!(got, good);
    assert_ne!(got, bad);
    let got = run_syntax("component_value_list.json", "f('x");
    let want = from_json(
        &json::parse(r#"[["function", "f", ["string", "x"], ["error", "eof-in-string"]]]"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(got, want);
    assert!(run_color("#ff000080", &s("rgba(255, 0, 0, 0.5)")).is_none());
    assert!(run_color("#ff000080", &s("rgba(255, 0, 0, 0.6)")).is_some());
    assert!(run_color("#ff0000", &J::Null).is_some());
}

/// Comparable JSON.
#[derive(Clone, Debug)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
}

impl PartialEq for J {
    fn eq(&self, other: &J) -> bool {
        match (self, other) {
            (J::Null, J::Null) => true,
            (J::Bool(a), J::Bool(b)) => a == b,
            (J::Num(a), J::Num(b)) => {
                a == b || (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0)
            }
            (J::Str(a), J::Str(b)) => a == b,
            (J::Arr(a), J::Arr(b)) => a == b,
            _ => false,
        }
    }
}

fn s(x: &str) -> J {
    J::Str(x.to_string())
}

fn from_json(v: &Value) -> Option<J> {
    Some(match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Number(n) => J::Num(*n),
        Value::String(_) => J::Str(v.as_str()?),
        Value::Array(a) => J::Arr(a.iter().map(from_json).collect::<Option<Vec<_>>>()?),
        Value::Object(_) => return None,
    })
}

fn num(p: &Parsed<'_>, kind: &str, n: &syntax::Num) -> Vec<J> {
    let repr = p
        .source
        .get(n.repr.0 as usize..n.repr.1 as usize)
        .unwrap_or("?");
    vec![
        s(kind),
        s(repr),
        J::Num(n.value),
        s(if n.is_integer { "integer" } else { "number" }),
    ]
}

fn token(p: &Parsed<'_>, t: &Token) -> J {
    match t {
        Token::Ident(v) => J::Arr(vec![s("ident"), s(v)]),
        Token::Function(v) => J::Arr(vec![s("function"), s(v)]),
        Token::AtKeyword(v) => J::Arr(vec![s("at-keyword"), s(v)]),
        Token::Hash(v, id) => J::Arr(vec![
            s("hash"),
            s(v),
            s(if *id { "id" } else { "unrestricted" }),
        ]),
        Token::String(v) => J::Arr(vec![s("string"), s(v)]),
        Token::BadString => J::Arr(vec![s("error"), s("bad-string")]),
        Token::Url(v) => J::Arr(vec![s("url"), s(v)]),
        Token::BadUrl => J::Arr(vec![s("error"), s("bad-url")]),
        Token::Delim(c) => J::Str(c.to_string()),
        Token::Number(n) => J::Arr(num(p, "number", n)),
        Token::Percentage(n) => J::Arr(num(p, "percentage", n)),
        Token::Dimension(n, u) => {
            let mut v = num(p, "dimension", n);
            v.push(s(u));
            J::Arr(v)
        }
        Token::UnicodeRange(a, b) => J::Arr(vec![
            s("unicode-range"),
            J::Num(*a as f64),
            J::Num(*b as f64),
        ]),
        Token::IncludeMatch => s("~="),
        Token::DashMatch => s("|="),
        Token::PrefixMatch => s("^="),
        Token::SuffixMatch => s("$="),
        Token::SubstringMatch => s("*="),
        Token::Column => s("||"),
        Token::Whitespace => s(" "),
        Token::Cdo => s("<!--"),
        Token::Cdc => s("-->"),
        Token::Colon => s(":"),
        Token::Semicolon => s(";"),
        Token::Comma => s(","),
        // Matched brackets become blocks; any bracket token left is unmatched.
        Token::RParen => J::Arr(vec![s("error"), s(")")]),
        Token::RBracket => J::Arr(vec![s("error"), s("]")]),
        Token::RBrace => J::Arr(vec![s("error"), s("}")]),
        Token::LParen | Token::LBracket | Token::LBrace => s("?open"),
    }
}

/// Render the siblings `start..end`. `eof_error` is appended after the last item (flat
/// index `items.len() - 1`) in whichever list contains it.
fn list(p: &Parsed<'_>, start: usize, end: usize, eof_error: Option<&str>) -> Vec<J> {
    let mut out = Vec::new();
    for i in siblings(&p.items, start, end) {
        out.push(value(p, i, eof_error));
    }
    if let Some(e) = eof_error {
        let last = p.items.len().wrapping_sub(1);
        if end == p.items.len() && start <= last && siblings_contain(p, start, end, last) {
            out.push(J::Arr(vec![s("error"), s(e)]));
        }
    }
    out
}

fn siblings_contain(p: &Parsed<'_>, start: usize, end: usize, k: usize) -> bool {
    siblings(&p.items, start, end).any(|i| i == k)
}

fn value(p: &Parsed<'_>, i: usize, eof_error: Option<&str>) -> J {
    match &p.items[i] {
        Item::Token(t) => token(p, t),
        Item::Block { kind, end } => {
            let mut v = match kind {
                BlockKind::Function(name) => vec![s("function"), s(name)],
                BlockKind::Paren => vec![s("()")],
                BlockKind::Bracket => vec![s("[]")],
                BlockKind::Brace => vec![s("{}")],
            };
            v.extend(list(p, i + 1, *end as usize, eof_error));
            J::Arr(v)
        }
    }
}

fn node(p: &Parsed<'_>, n: &Node) -> J {
    match n {
        Node::AtRule {
            name,
            prelude,
            block,
        } => J::Arr(vec![
            s("at-rule"),
            s(name),
            J::Arr(list(p, prelude.0 as usize, prelude.1 as usize, None)),
            match block {
                Some(b) => J::Arr(block_list(p, *b as usize)),
                None => J::Null,
            },
        ]),
        Node::QualifiedRule { prelude, block } => J::Arr(vec![
            s("qualified rule"),
            J::Arr(list(p, prelude.0 as usize, prelude.1 as usize, None)),
            J::Arr(block_list(p, *block as usize)),
        ]),
        Node::Declaration {
            name,
            value,
            important,
        } => J::Arr(vec![
            s("declaration"),
            s(name),
            J::Arr(list(p, value.0 as usize, value.1 as usize, None)),
            J::Bool(*important),
        ]),
        Node::Error(e) => J::Arr(vec![
            s("error"),
            s(match e {
                SyntaxError::Empty => "empty",
                SyntaxError::Invalid => "invalid",
                SyntaxError::ExtraInput => "extra-input",
            }),
        ]),
    }
}

fn block_list(p: &Parsed<'_>, b: usize) -> Vec<J> {
    let (s, e) = syntax::block_contents(&p.items, b);
    list(p, s, e, None)
}

fn nodes(p: &Parsed<'_>, ns: &[Node]) -> J {
    J::Arr(ns.iter().map(|n| node(p, n)).collect())
}

fn eof_error(p: &Parsed<'_>) -> Option<&'static str> {
    p.token_errors.iter().rev().find_map(|(e, _)| match e {
        TokenError::EofInString => Some("eof-in-string"),
        TokenError::EofInUrl => Some("eof-in-url"),
        _ => None,
    })
}

fn run_syntax(file: &str, css: &str) -> J {
    match file {
        "component_value_list.json" => {
            let p = syntax::parse_component_value_list(css, true);
            let e = eof_error(&p);
            J::Arr(list(&p, 0, p.items.len(), e))
        }
        "one_component_value.json" => {
            let (p, r) = syntax::parse_one_component_value(css, true);
            match r {
                Ok(i) => value(&p, i, None),
                Err(e) => node(&p, &Node::Error(e)),
            }
        }
        "declaration_list.json" => {
            let (p, ns) = syntax::parse_declaration_list(css, true);
            nodes(&p, &ns)
        }
        "blocks_contents.json" => {
            let (p, ns) = syntax::parse_blocks_contents(css, true);
            nodes(&p, &ns)
        }
        "one_declaration.json" => {
            let (p, n) = syntax::parse_one_declaration(css, true);
            node(&p, &n)
        }
        "one_rule.json" => {
            let (p, n) = syntax::parse_one_rule(css, true);
            node(&p, &n)
        }
        "rule_list.json" => {
            let (p, ns) = syntax::parse_rule_list(css, true);
            nodes(&p, &ns)
        }
        "stylesheet.json" => {
            let (p, ns) = syntax::parse_stylesheet_nodes(css, true);
            nodes(&p, &ns)
        }
        "An+B.json" => {
            let p = syntax::parse_component_value_list(css, false);
            match syntax::parse_anb(&p.items, 0, p.items.len()) {
                Some((a, b)) => J::Arr(vec![J::Num(a as f64), J::Num(b as f64)]),
                None => J::Null,
            }
        }
        _ => panic!("no runner for {file}"),
    }
}

/// Parse an expected colour serialization: `rgb(r, g, b)` / `rgba(r, g, b, a)`.
fn expected_rgba(text: &str) -> Option<[f64; 4]> {
    let (inner, alpha) = if let Some(x) = text.strip_prefix("rgba(") {
        (x.strip_suffix(')')?, true)
    } else {
        (text.strip_prefix("rgb(")?.strip_suffix(')')?, false)
    };
    let v: Vec<f64> = inner
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    match (alpha, v.as_slice()) {
        (false, [r, g, b]) => Some([*r, *g, *b, 1.0]),
        (true, [r, g, b, a]) => Some([*r, *g, *b, *a]),
        _ => None,
    }
}

fn run_color(css: &str, expected: &J) -> Option<String> {
    let got = parse_color(css);
    match (expected, got) {
        (J::Null, None) => None,
        (J::Null, Some(c)) => Some(format!("expected invalid, got {c:?}")),
        (J::Str(e), Some(Color::CurrentColor)) if e == "currentcolor" => None,
        (J::Str(e), Some(Color::Rgba { r, g, b, a })) => {
            let Some(x) = expected_rgba(e) else {
                return Some(format!("unreadable expectation {e:?}"));
            };
            let ok = (r - x[0]).abs() <= 0.01
                && (g - x[1]).abs() <= 0.01
                && (b - x[2]).abs() <= 0.01
                && (a - x[3]).abs() <= 0.0025;
            (!ok).then(|| format!("expected {e}, got rgba({r}, {g}, {b}, {a})"))
        }
        (e, got) => Some(format!("expected {e:?}, got {got:?}")),
    }
}

fn run_file(file: &str) {
    let path = data_dir().join(file);
    let root = json::parse_file(&path);
    let cases = root.as_array().expect("top-level array");
    assert!(cases.len() % 2 == 0, "{file}: odd number of items");
    let exp = skip_list();
    let mut report: Report<'_> = exp.report(&format!("css-parsing-tests/{file}"));
    for (k, pair) in cases.chunks(2).enumerate() {
        let id = format!("{file}#{k}");
        let (Some(input), Some(expected)) = (pair[0].as_str(), from_json(&pair[1])) else {
            report.not_applicable();
            continue;
        };
        let failure = if file.starts_with("color_") {
            run_color(&input, &expected)
        } else {
            let got = run_syntax(file, &input);
            (got != expected)
                .then(|| format!("input: {input:?}\nexpected: {expected:?}\n     got: {got:?}"))
        };
        report.record(&id, failure);
    }
    assert!(report.total() > 0, "{file}: no cases ran");
    report.finish();
}
