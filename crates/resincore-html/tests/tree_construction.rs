//! html5lib tree-construction tests and the other acceptance tests of the tree builder
//! (phase-1 design §8.4, §11.2, §14.3 row E).
//!
//! - One `#[test]` per `.dat` file; `file_list_matches_folder` fails on an unregistered file.
//! - A case is `(file, index of the #data block, scripting flag)` with id
//!   `<file>#<index>:<on|off>`. `#script-on` / `#script-off` run one mode; otherwise both run.
//! - `#document-fragment` cases run through `parse_fragment` (`svg x` / `math x` give the
//!   namespace).
//! - The tree printed by `resincore_dom::debug::write_html5lib_tree` must equal `#document`
//!   exactly; `#errors` are not compared in phase 1.
//! - Every case is also fed one code point at a time through `Parser::feed` and must give the
//!   same tree; `check_invariants()` runs after every parse.
//! - Skip list: `tests/expectations/tree-construction.skip` (every entry needs a reason; the
//!   `budget` test caps it at 1% of the cases).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use resincore_dom::{Document, DomLimits, Namespace, NodeKind, QuirksMode, debug};
use resincore_encoding::Source;
use resincore_html::{
    ByteInput, FragmentContext, ParseLimits, ParseOptions, ParseOutput, Parser, parse_bytes,
    parse_fragment, parse_str,
};
use resincore_testutil::dat::{self, Test};
use resincore_testutil::expect::Expectations;

macro_rules! tree_files {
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

tree_files! {
    adoption01 => "adoption01.dat",
    adoption02 => "adoption02.dat",
    blocks => "blocks.dat",
    comments01 => "comments01.dat",
    doctype01 => "doctype01.dat",
    domjs_unsafe => "domjs-unsafe.dat",
    entities01 => "entities01.dat",
    entities02 => "entities02.dat",
    foreign_fragment => "foreign-fragment.dat",
    html5test_com => "html5test-com.dat",
    inbody01 => "inbody01.dat",
    isindex => "isindex.dat",
    main_element => "main-element.dat",
    math => "math.dat",
    menuitem_element => "menuitem-element.dat",
    namespace_sensitivity => "namespace-sensitivity.dat",
    noscript01 => "noscript01.dat",
    pending_spec_changes_plain_text_unsafe => "pending-spec-changes-plain-text-unsafe.dat",
    pending_spec_changes => "pending-spec-changes.dat",
    plain_text_unsafe => "plain-text-unsafe.dat",
    quirks01 => "quirks01.dat",
    ruby => "ruby.dat",
    scriptdata01 => "scriptdata01.dat",
    search_element => "search-element.dat",
    svg => "svg.dat",
    tables01 => "tables01.dat",
    template => "template.dat",
    tests1 => "tests1.dat",
    tests10 => "tests10.dat",
    tests11 => "tests11.dat",
    tests12 => "tests12.dat",
    tests14 => "tests14.dat",
    tests15 => "tests15.dat",
    tests16 => "tests16.dat",
    tests17 => "tests17.dat",
    tests18 => "tests18.dat",
    tests19 => "tests19.dat",
    tests2 => "tests2.dat",
    tests20 => "tests20.dat",
    tests21 => "tests21.dat",
    tests22 => "tests22.dat",
    tests23 => "tests23.dat",
    tests24 => "tests24.dat",
    tests25 => "tests25.dat",
    tests26 => "tests26.dat",
    tests3 => "tests3.dat",
    tests4 => "tests4.dat",
    tests5 => "tests5.dat",
    tests6 => "tests6.dat",
    tests7 => "tests7.dat",
    tests8 => "tests8.dat",
    tests9 => "tests9.dat",
    tests_inner_html_1 => "tests_innerHTML_1.dat",
    tricky01 => "tricky01.dat",
    void_in_phrasing => "void-in-phrasing.dat",
    webkit01 => "webkit01.dat",
    webkit02 => "webkit02.dat",
}

fn tree_dir() -> PathBuf {
    resincore_testutil::data_path("tests/data/html5lib-tests/tree-construction")
}

fn skip_list() -> Expectations {
    Expectations::load(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expectations/tree-construction.skip"),
    )
}

#[test]
fn file_list_matches_folder() {
    let mut on_disk: Vec<String> = std::fs::read_dir(tree_dir())
        .expect("tree-construction test folder")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".dat"))
        .collect();
    on_disk.sort();
    let mut known: Vec<String> = FILES.iter().map(|s| s.to_string()).collect();
    known.sort();
    assert_eq!(
        on_disk, known,
        "register new .dat files in tests/tree_construction.rs"
    );
}

/// The scripting modes a test runs in.
fn modes(test: &Test) -> Vec<bool> {
    match (test.has("script-on"), test.has("script-off")) {
        (true, _) => vec![true],
        (_, true) => vec![false],
        _ => vec![false, true],
    }
}

/// Milestone M1.3: at most 1% of the cases are skipped, and every skip names its reason.
#[test]
fn budget() {
    let total: usize = FILES
        .iter()
        .map(|f| {
            dat::parse_file(&tree_dir().join(f))
                .iter()
                .map(|t| modes(t).len())
                .sum::<usize>()
        })
        .sum();
    let exp = skip_list();
    assert!(
        exp.len() * 100 <= total,
        "tree-construction.skip has {} entries, more than 1% of {total} cases",
        exp.len()
    );
    let text = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expectations/tree-construction.skip"),
    )
    .unwrap_or_default();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let reason = line.split_once('\t').map_or("", |(_, r)| r.trim());
        assert!(
            !reason.is_empty() && reason != "TODO",
            "skip entry without a reason: {line}"
        );
    }
    eprintln!("tree construction: {total} cases, {} skipped", exp.len());
}

/// The fragment context of a `#document-fragment` line.
fn context_of(line: &str) -> (Namespace, &str) {
    if let Some(n) = line.strip_prefix("svg ") {
        (Namespace::Svg, n)
    } else if let Some(n) = line.strip_prefix("math ") {
        (Namespace::MathMl, n)
    } else {
        (Namespace::Html, line)
    }
}

fn options(scripting: bool) -> ParseOptions {
    ParseOptions {
        scripting,
        ..ParseOptions::default()
    }
}

/// The html5lib dump of a parse result (the `<html>` element's children for fragments).
fn dump(out: &ParseOutput, fragment: bool) -> String {
    let doc = &out.document;
    let root = if fragment {
        match doc.document_element() {
            Some(e) => e.id(),
            None => return String::new(),
        }
    } else {
        doc.root()
    };
    let mut s = String::new();
    debug::write_html5lib_tree(doc, root, &mut s).expect("serializer");
    if s.ends_with('\n') {
        s.pop();
    }
    s
}

/// Parse `data` whole, or one code point at a time.
fn parse(data: &str, fragment: Option<&str>, scripting: bool, per_char: bool) -> ParseOutput {
    let opts = options(scripting);
    if let Some(ctx) = fragment {
        let (namespace, local_name) = context_of(ctx);
        let context = FragmentContext {
            namespace,
            local_name,
            quirks_mode: QuirksMode::NoQuirks,
        };
        if !per_char {
            return parse_fragment(data, &context, &opts);
        }
        return feed_chars(Parser::new_fragment(&opts, &context), data);
    }
    if per_char {
        return feed_chars(Parser::new(&opts), data);
    }
    parse_str(data, &opts)
}

fn feed_chars(mut p: Parser, data: &str) -> ParseOutput {
    let mut buf = [0u8; 4];
    for c in data.chars() {
        p.feed(c.encode_utf8(&mut buf));
    }
    p.finish()
}

/// Run one case; `Some(description)` on failure.
fn run_case(data: &str, expected: &str, fragment: Option<&str>, scripting: bool) -> Option<String> {
    let out = parse(data, fragment, scripting, false);
    let mut failure = String::new();
    if let Err(e) = out.document.check_invariants() {
        failure.push_str(&format!(
            "invariant violated: {e}
"
        ));
    }
    let got = dump(&out, fragment.is_some());
    if got != expected {
        failure.push_str(&format!(
            "  input:
{data}
  context: {fragment:?}
  expected:
{expected}
  got:
{got}
"
        ));
    } else {
        let streamed = parse(data, fragment, scripting, true);
        let s = dump(&streamed, fragment.is_some());
        if s != got {
            failure.push_str(&format!(
                "fed one code point at a time, the tree differs
  input:
{data}
  whole:
{got}
  streamed:
{s}
"
            ));
        }
        if let Err(e) = streamed.document.check_invariants() {
            failure.push_str(&format!(
                "invariant violated (streamed): {e}
"
            ));
        }
    }
    (!failure.is_empty()).then_some(failure)
}

fn run_file(file: &str) {
    let tests = dat::parse_file(&tree_dir().join(file));
    let exp = skip_list();
    let mut report = exp.report(&format!("html5lib tree-construction {file}"));
    for (index, test) in tests.iter().enumerate() {
        let data = test.data();
        let expected = test.section("document").unwrap_or("");
        let fragment = test.section("document-fragment").map(str::trim);
        for scripting in modes(test) {
            let id = format!("{file}#{index}:{}", if scripting { "on" } else { "off" });
            let failure = run_case(data, expected, fragment, scripting).map(|f| {
                format!(
                    "line {}
{f}",
                    test.line
                )
            });
            report.record(&id, failure);
        }
    }
    report.finish();
}

/// Pass counts over the whole suite by kind (document with scripting off / on, fragment).
/// The per-file tests enforce the results; this one prints the totals and checks the 99%
/// acceptance bar.
#[test]
fn totals() {
    // [off, on, fragment] x [passed, total]
    let mut counts = [[0usize; 2]; 3];
    for file in FILES {
        for test in dat::parse_file(&tree_dir().join(file)) {
            let data = test.data();
            let expected = test.section("document").unwrap_or("");
            let fragment = test.section("document-fragment").map(str::trim);
            for scripting in modes(&test) {
                let kind = match (fragment.is_some(), scripting) {
                    (true, _) => 2,
                    (false, false) => 0,
                    (false, true) => 1,
                };
                counts[kind][1] += 1;
                if run_case(data, expected, fragment, scripting).is_none() {
                    counts[kind][0] += 1;
                }
            }
        }
    }
    let passed: usize = counts.iter().map(|c| c[0]).sum();
    let total: usize = counts.iter().map(|c| c[1]).sum();
    eprintln!(
        "tree construction: {passed}/{total} passed; documents scripting off {}/{}, scripting on {}/{}, fragments {}/{}",
        counts[0][0], counts[0][1], counts[1][0], counts[1][1], counts[2][0], counts[2][1]
    );
    assert!(passed * 100 >= total * 99, "{passed}/{total} is below 99%");
}

// ---------------------------------------------------------------- limits and hostile input

fn assert_fast(what: &str, started: Instant) {
    let took = started.elapsed();
    eprintln!("{what}: {took:?}");
    assert!(
        took < Duration::from_secs(1),
        "{what} took {took:?} (budget 1 s in a debug build)"
    );
}

fn depth_of_deepest(doc: &Document) -> usize {
    let mut max = 0;
    for n in doc.get(doc.root()).expect("root").descendants() {
        let mut d = 0;
        let mut cur = n.parent();
        while let Some(p) = cur {
            d += 1;
            cur = p.parent();
        }
        max = max.max(d);
    }
    max
}

#[test]
fn hostile_many_b() {
    let input = "<b>".repeat(100_000);
    let started = Instant::now();
    let out = parse_str(&input, &ParseOptions::default());
    assert_fast("<b> x 100,000", started);
    assert!(out.truncated, "depth limit must mark the output truncated");
    out.document.check_invariants().expect("invariants");
    assert!(depth_of_deepest(&out.document) <= 512 + 2);
}

#[test]
fn hostile_nested_tables() {
    for (what, unit) in [
        ("<table> x 10,000", "<table>"),
        ("<table><tr><td> x 10,000", "<table><tr><td>"),
    ] {
        let input = unit.repeat(10_000);
        let started = Instant::now();
        let out = parse_str(&input, &ParseOptions::default());
        assert_fast(what, started);
        out.document.check_invariants().expect("invariants");
        assert!(depth_of_deepest(&out.document) <= 512 + 2);
    }
}

#[test]
fn hostile_many_attributes() {
    let mut input = String::from("<div");
    for i in 0..50_000 {
        input.push_str(&format!(" a{i}=v"));
    }
    input.push_str("></div>");
    let started = Instant::now();
    let out = parse_str(&input, &ParseOptions::default());
    assert_fast("50,000 attributes on one element", started);
    out.document.check_invariants().expect("invariants");
    let div = out
        .document
        .get(out.document.root())
        .unwrap()
        .descendants()
        .find(|n| n.local_name() == "div")
        .expect("div");
    assert_eq!(div.attrs().len(), 50_000);
    assert!(!out.truncated);
}

#[test]
fn hostile_many_attributes_formatting_and_merge() {
    // A formatting element keeps a copy of its attributes; a second <html> merges them.
    let mut attrs = String::new();
    for i in 0..20_000 {
        attrs.push_str(&format!(" a{i}=v"));
    }
    let input = format!("<html{attrs}><b{attrs}><b{attrs}><p>x</b><html{attrs} z=1>");
    let started = Instant::now();
    let out = parse_str(&input, &ParseOptions::default());
    assert_fast(
        "formatting element and <html> merge with 20,000 attributes",
        started,
    );
    out.document.check_invariants().expect("invariants");
    let html = out.document.document_element().expect("html");
    assert_eq!(html.attrs().len(), 20_001);
}

#[test]
fn depth_limit_inserts_siblings() {
    let input = "<div>".repeat(600);
    let out = parse_str(&input, &ParseOptions::default());
    assert!(out.truncated);
    out.document.check_invariants().expect("invariants");
    // html > body > div x 510 (stack of 512), the rest are siblings at the limit.
    let depth = depth_of_deepest(&out.document);
    assert!(depth <= 513, "depth {depth}");
    let divs = out
        .document
        .get(out.document.root())
        .unwrap()
        .descendants()
        .filter(|n| n.local_name() == "div")
        .count();
    assert_eq!(divs, 600, "no element is lost");

    let small = ParseOptions {
        limits: ParseLimits {
            max_depth: 700,
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    let out = parse_str(&input, &small);
    assert!(!out.truncated);
}

#[test]
fn node_limit_stops_and_truncates() {
    let opts = ParseOptions {
        limits: ParseLimits {
            dom: DomLimits {
                max_nodes: 50,
                ..DomLimits::default()
            },
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    let input = "<p>a</p>".repeat(1_000);
    let out = parse_str(&input, &opts);
    assert!(out.truncated);
    assert!(out.document.node_count() <= 50);
    out.document.check_invariants().expect("invariants");
    let mut s = String::new();
    debug::write_html5lib_tree(&out.document, out.document.root(), &mut s).unwrap();

    // The same through the fragment entry point.
    let ctx = FragmentContext {
        namespace: Namespace::Html,
        local_name: "div",
        quirks_mode: QuirksMode::NoQuirks,
    };
    let out = parse_fragment(&input, &ctx, &opts);
    assert!(out.truncated);
    out.document.check_invariants().expect("invariants");
}

#[test]
fn input_limit_truncates() {
    let opts = ParseOptions {
        limits: ParseLimits {
            max_input_bytes: 10,
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    let out = parse_str("<p>0123456789abcdef", &opts);
    assert!(out.truncated);
    let out = parse_bytes(
        &ByteInput {
            bytes: "<p>0123456789abcdef".as_bytes(),
            ..ByteInput::default()
        },
        &opts,
    );
    assert!(out.truncated);
}

#[test]
fn errors_are_counted_and_capped() {
    let opts = ParseOptions {
        collect_errors: true,
        limits: ParseLimits {
            max_errors: 3,
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    let out = parse_str("<p a a a a a a>\0\0\0</x>", &opts);
    assert!(out.error_count > 3);
    assert_eq!(out.errors.len(), 3);
    let out = parse_str("<p a a a a a a>", &ParseOptions::default());
    assert!(out.error_count > 0);
    assert!(out.errors.is_empty());
}

#[test]
fn streaming_long_input_random_splits() {
    // One long document, fed in seeded random chunk sizes, equals the whole parse.
    let page = std::fs::read(resincore_testutil::data_path(
        "tests/data/static-10/en-forms-misc.html",
    ))
    .expect("static-10 page");
    let text = String::from_utf8_lossy(&page).into_owned();
    let whole = dump(&parse_str(&text, &ParseOptions::default()), false);
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    for _ in 0..8 {
        let mut p = Parser::new(&ParseOptions::default());
        let mut rest = text.as_str();
        while !rest.is_empty() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut n = 1 + (seed % 700) as usize;
            n = n.min(rest.len());
            while !rest.is_char_boundary(n) {
                n += 1;
            }
            let (a, b) = rest.split_at(n);
            p.feed(a);
            rest = b;
        }
        assert_eq!(dump(&p.finish(), false), whole);
    }
}

// ---------------------------------------------------------------- encoding and parse_bytes

#[test]
fn late_meta_restarts() {
    let mut page = Vec::new();
    page.extend_from_slice(b"<!DOCTYPE html><html><head><!-- ");
    page.extend(std::iter::repeat_n(b'x', 2000));
    page.extend_from_slice(b" --><meta charset=\"windows-874\"><title>t</title></head><body>");
    page.extend_from_slice(&[0xA1, 0xD2]); // "กา" in windows-874
    page.extend_from_slice(b"</body></html>");
    let out = parse_bytes(
        &ByteInput {
            bytes: &page,
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert!(out.restarted);
    assert_eq!(out.encoding.name(), "windows-874");
    assert_eq!(out.encoding_source, Source::MetaPrescan);
    let text: String = out
        .document
        .get(out.document.root())
        .unwrap()
        .descendants()
        .filter(|n| n.kind() == NodeKind::Text)
        .filter_map(|n| n.text())
        .collect();
    assert!(text.contains("กา"), "{text:?}");

    // A transport label is certain: no restart.
    let out = parse_bytes(
        &ByteInput {
            bytes: &page,
            transport_label: Some(b"windows-1252"),
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert!(!out.restarted);
    assert_eq!(out.encoding.name(), "windows-1252");

    // The same encoding as sniffed: no restart.
    let out = parse_bytes(
        &ByteInput {
            bytes: &page,
            locale: Some("th"),
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert!(!out.restarted);
    assert_eq!(out.encoding.name(), "windows-874");
    assert_eq!(out.encoding_source, Source::LocaleDefault);
}

#[test]
fn unsupported_encoding_falls_back() {
    let out = parse_bytes(
        &ByteInput {
            bytes: b"<meta charset=shift_jis><p>abc",
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert_eq!(out.encoding.name(), "windows-1252");
    assert_eq!(
        out.encoding_unsupported.map(|e| e.name()),
        Some("Shift_JIS")
    );
    assert!(!out.restarted);
}

#[test]
fn bom_is_removed() {
    let out = parse_bytes(
        &ByteInput {
            bytes: b"\xEF\xBB\xBF<p>x",
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert_eq!(out.encoding_source, Source::Bom);
    let got = dump(&out, false);
    assert_eq!(
        got,
        "| <html>\n|   <head>\n|   <body>\n|     <p>\n|       \"x\""
    );
    let out = parse_bytes(
        &ByteInput {
            bytes: b"\xFF\xFE<\0p\0>\0x\0",
            ..ByteInput::default()
        },
        &ParseOptions::default(),
    );
    assert_eq!(out.encoding.name(), "UTF-16LE");
    assert_eq!(dump(&out, false), got);
}

/// html5lib `encoding/*.dat` through `parse_bytes` (prescan plus the tree builder's "change the
/// encoding"). This covers the cases that `resincore-encoding`'s prescan-only runner skips
/// (`tests1.dat#47`–`#53`: the `<meta>` follows a comment longer than 1024 bytes).
#[test]
fn html5lib_encoding_through_parse_bytes() {
    let dir = resincore_testutil::data_path("tests/data/html5lib-tests/encoding");
    let mut total = 0;
    let mut failures = Vec::new();
    let mut late = 0;
    for file in ["tests1.dat", "tests2.dat", "test-yahoo-jp.dat"] {
        for (i, test) in dat::parse_file(&dir.join(file)).iter().enumerate() {
            let data = test.section_bytes("data").unwrap_or_default();
            let want = String::from_utf8_lossy(test.section_bytes("encoding").unwrap_or_default())
                .trim()
                .to_string();
            let out = parse_bytes(
                &ByteInput {
                    bytes: data,
                    ..ByteInput::default()
                },
                &ParseOptions::default(),
            );
            out.document.check_invariants().expect("invariants");
            total += 1;
            let got = out.encoding_unsupported.unwrap_or(out.encoding).name();
            if !got.eq_ignore_ascii_case(&want) {
                failures.push(format!("{file}#{i}: expected {want}, got {got}"));
            }
            if file == "tests1.dat" && (47..=53).contains(&i) {
                assert!(out.restarted, "{file}#{i} must restart");
                late += 1;
            }
        }
    }
    eprintln!(
        "html5lib encoding via parse_bytes: {} / {total} pass",
        total - failures.len()
    );
    assert_eq!(late, 7);
    assert!(failures.is_empty(), "{failures:#?}");
}

// ---------------------------------------------------------------- static-10

/// One `[[page]]` of `tests/data/static-10/MANIFEST.toml` (only the fields used here).
#[derive(Debug, Default)]
struct Page {
    file: String,
    content_type: String,
    host: String,
    expected_encoding: String,
    expected_source: String,
}

fn manifest() -> Vec<Page> {
    let text = std::fs::read_to_string(resincore_testutil::data_path(
        "tests/data/static-10/MANIFEST.toml",
    ))
    .expect("MANIFEST.toml");
    let mut pages: Vec<Page> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line == "[[page]]" {
            pages.push(Page::default());
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim().trim_matches('"').to_string());
        let Some(p) = pages.last_mut() else {
            continue;
        };
        match k {
            "file" => p.file = v,
            "content_type" => p.content_type = v,
            "host" => p.host = v,
            "expected_encoding" => p.expected_encoding = v,
            "expected_source" => p.expected_source = v,
            _ => {}
        }
    }
    pages
}

/// The `charset` parameter of a `Content-Type` value (enough for the manifest's values).
fn charset_of(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| v.trim().trim_matches('"'))
    })
}

#[test]
fn static10_pages() {
    let pages = manifest();
    assert_eq!(pages.len(), 10, "MANIFEST.toml lists ten pages");
    for page in &pages {
        let bytes = std::fs::read(resincore_testutil::data_path(&format!(
            "tests/data/static-10/{}",
            page.file
        )))
        .expect("page");
        let input = ByteInput {
            bytes: &bytes,
            transport_label: charset_of(&page.content_type).map(str::as_bytes),
            host: Some(&page.host),
            ..ByteInput::default()
        };
        for scripting in [false, true] {
            let out = parse_bytes(
                &input,
                &ParseOptions {
                    scripting,
                    ..ParseOptions::default()
                },
            );
            assert_eq!(out.encoding.name(), page.expected_encoding, "{}", page.file);
            assert_eq!(
                format!("{:?}", out.encoding_source),
                page.expected_source,
                "{}",
                page.file
            );
            assert!(!out.restarted, "{}", page.file);
            assert!(!out.truncated, "{}", page.file);
            assert!(out.encoding_unsupported.is_none(), "{}", page.file);
            out.document
                .check_invariants()
                .unwrap_or_else(|e| panic!("{}: {e}", page.file));
            let mut s = String::new();
            debug::write_html5lib_tree(&out.document, out.document.root(), &mut s).unwrap();
            assert!(s.contains("<body>"), "{}", page.file);
            eprintln!(
                "{} (scripting {}): {} via {:?}, {} nodes, {} parse errors",
                page.file,
                if scripting { "on" } else { "off" },
                out.encoding.name(),
                out.encoding_source,
                out.document.node_count(),
                out.error_count
            );
        }
    }
    // The alternative sniff paths of the windows-874 page without meta.
    let bytes = std::fs::read(resincore_testutil::data_path(
        "tests/data/static-10/th-blog-874-nometa.html",
    ))
    .expect("page");
    for (host, locale, enc, source) in [
        ("example.co.th", None, "windows-874", Source::TldDefault),
        (
            "example.com",
            Some("th"),
            "windows-874",
            Source::LocaleDefault,
        ),
        ("example.com", None, "windows-1252", Source::Fallback),
    ] {
        let out = parse_bytes(
            &ByteInput {
                bytes: &bytes,
                host: Some(host),
                locale,
                ..ByteInput::default()
            },
            &ParseOptions::default(),
        );
        assert_eq!((out.encoding.name(), out.encoding_source), (enc, source));
        out.document.check_invariants().expect("invariants");
    }
}
