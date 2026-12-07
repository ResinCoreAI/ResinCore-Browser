//! html5lib tokenizer tests (phase-1 design §6.4, §11.2).
//!
//! - One `#[test]` per `.test` file; `file_list_matches_folder` fails on an unregistered file.
//! - A case is `(file, index in "tests", initial state)` with id `<file>#<index>:<state>`.
//! - Tokens are compared after merging adjacent `Characters` / `NullCharacter`; error codes
//!   are compared in order (gate); line/col are counted and printed but not gated.
//! - Inputs with lone surrogates cannot be a `&str`: counted as not-applicable.
//! - Every case is also re-fed in chunks (every code point boundary for inputs of at most 64
//!   code points, 16 seeded random splits for longer ones) and must give the same tokens and
//!   errors as feeding it whole.
//! - Skip list: `tests/expectations/tokenizer.skip` (the milestone requires it to be empty).

use std::collections::BTreeMap;
use std::path::PathBuf;

use resincore_html::ParseError;
use resincore_html::tokenizer::{SinkResult, SourcePos, State, Token, TokenSink, Tokenizer};
use resincore_testutil::expect::Expectations;
use resincore_testutil::json::{self, Value};

macro_rules! tokenizer_files {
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

tokenizer_files! {
    content_model_flags => "contentModelFlags.test",
    domjs => "domjs.test",
    entities => "entities.test",
    escape_flag => "escapeFlag.test",
    named_entities => "namedEntities.test",
    numeric_entities => "numericEntities.test",
    pending_spec_changes => "pendingSpecChanges.test",
    test1 => "test1.test",
    test2 => "test2.test",
    test3 => "test3.test",
    test4 => "test4.test",
    unicode_chars => "unicodeChars.test",
    unicode_chars_problematic => "unicodeCharsProblematic.test",
}

/// Files in the folder that are deliberately not run, with the reason.
const NOT_RUN: &[(&str, &str)] = &[(
    "xmlViolation.test",
    "expects the \"coercing an HTML DOM into an infoset\" tweaks (XML behaviour), not the HTML tokenizer",
)];

fn tokenizer_dir() -> PathBuf {
    resincore_testutil::data_path("tests/data/html5lib-tests/tokenizer")
}

fn skip_list() -> Expectations {
    Expectations::load(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expectations/tokenizer.skip"),
    )
}

#[test]
fn file_list_matches_folder() {
    let mut on_disk: Vec<String> = std::fs::read_dir(tokenizer_dir())
        .expect("tokenizer test folder")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".test"))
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
        "register new .test files in tests/tokenizer.rs (FILES or NOT_RUN)"
    );
}

/// Milestone M1.2: the tokenizer skip list is empty.
#[test]
fn budget() {
    let exp = skip_list();
    assert_eq!(exp.len(), 0, "tokenizer.skip must be empty at M1.2");
}

/// A token in comparable form.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Doctype(Option<String>, Option<String>, Option<String>, bool),
    StartTag(String, BTreeMap<String, String>, bool),
    EndTag(String),
    Comment(String),
    Pi(String, String),
    Chars(String),
}

#[derive(Default)]
struct Collect {
    toks: Vec<Tok>,
    errors: Vec<(ParseError, SourcePos)>,
    attr_order_ok: bool,
}

impl Collect {
    fn chars(&mut self, s: &str) {
        if let Some(Tok::Chars(t)) = self.toks.last_mut() {
            t.push_str(s);
        } else {
            self.toks.push(Tok::Chars(s.to_string()));
        }
    }
}

impl TokenSink for Collect {
    fn token(&mut self, token: Token<'_>, _pos: SourcePos) -> SinkResult {
        match token {
            Token::Characters(s) => self.chars(s),
            Token::NullCharacter => self.chars("\0"),
            Token::Doctype(d) => self.toks.push(Tok::Doctype(
                d.name.map(str::to_string),
                d.public_id.map(str::to_string),
                d.system_id.map(str::to_string),
                !d.force_quirks,
            )),
            Token::StartTag(t) => {
                let attrs: BTreeMap<String, String> = t
                    .attrs()
                    .map(|a| (a.name.to_string(), a.value.to_string()))
                    .collect();
                if attrs.len() != t.attr_count() {
                    self.attr_order_ok = false;
                }
                self.toks
                    .push(Tok::StartTag(t.name.to_string(), attrs, t.self_closing));
            }
            Token::EndTag(t) => self.toks.push(Tok::EndTag(t.name.to_string())),
            Token::Comment(c) => self.toks.push(Tok::Comment(c.to_string())),
            Token::ProcessingInstruction { target, data } => self
                .toks
                .push(Tok::Pi(target.to_string(), data.to_string())),
            Token::Eof => {}
        }
        SinkResult::Continue
    }

    fn parse_error(&mut self, error: ParseError, pos: SourcePos) {
        self.errors.push((error, pos));
    }
}

fn tokenize(chunks: &[&str], state: State, last_start_tag: Option<&str>) -> Collect {
    let mut t = Tokenizer::new();
    t.set_processing_instructions(true);
    t.set_state(state);
    if let Some(tag) = last_start_tag {
        t.set_last_start_tag(tag);
    }
    let mut c = Collect {
        attr_order_ok: true,
        ..Collect::default()
    };
    for chunk in chunks {
        t.feed(chunk, &mut c);
    }
    t.finish(&mut c);
    c
}

fn state_of(name: &str) -> Option<State> {
    Some(match name {
        "Data state" => State::Data,
        "PLAINTEXT state" => State::Plaintext,
        "RCDATA state" => State::Rcdata,
        "RAWTEXT state" => State::Rawtext,
        "Script data state" => State::ScriptData,
        "CDATA section state" => State::CdataSection,
        _ => return None,
    })
}

/// A JSON string as Rust string (after the extra unescaping of `doubleEscaped`), or `None`
/// if it contains a lone surrogate.
fn text(v: &Value, double: bool) -> Option<String> {
    let units = v.as_utf16()?;
    if double {
        String::from_utf16(&json::unescape_double(units)).ok()
    } else {
        String::from_utf16(units).ok()
    }
}

fn opt_text(v: Option<&Value>, double: bool) -> Option<Option<String>> {
    match v {
        None => Some(None),
        Some(v) if v.is_null() => Some(None),
        Some(v) => text(v, double).map(Some),
    }
}

/// Expected tokens; `None` if a string is not representable.
fn expected_tokens(output: &[Value], double: bool) -> Option<Vec<Tok>> {
    let mut out: Vec<Tok> = Vec::new();
    for t in output {
        let a = t.as_array()?;
        let kind = a.first()?.as_str()?;
        let tok = match kind.as_str() {
            "DOCTYPE" => Tok::Doctype(
                opt_text(a.get(1), double)?,
                opt_text(a.get(2), double)?,
                opt_text(a.get(3), double)?,
                a.get(4)?.as_bool()?,
            ),
            "StartTag" => {
                let mut attrs = BTreeMap::new();
                for (k, v) in a.get(2)?.as_object()? {
                    let k = if double {
                        let units: Vec<u16> = k.encode_utf16().collect();
                        String::from_utf16(&json::unescape_double(&units)).ok()?
                    } else {
                        k.clone()
                    };
                    attrs.insert(k, text(v, double)?);
                }
                let sc = a.get(3).and_then(Value::as_bool).unwrap_or(false);
                Tok::StartTag(text(a.get(1)?, double)?, attrs, sc)
            }
            "EndTag" => Tok::EndTag(text(a.get(1)?, double)?),
            "Comment" => Tok::Comment(text(a.get(1)?, double)?),
            "ProcessingInstruction" => Tok::Pi(text(a.get(1)?, double)?, text(a.get(2)?, double)?),
            "Character" => {
                let s = text(a.get(1)?, double)?;
                if let Some(Tok::Chars(prev)) = out.last_mut() {
                    prev.push_str(&s);
                    continue;
                }
                Tok::Chars(s)
            }
            other => panic!("unknown token kind {other}"),
        };
        out.push(tok);
    }
    Some(out)
}

/// Deterministic xorshift for the random splits.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Split `input` at the given byte offsets (code point boundaries).
fn split_at<'a>(input: &'a str, cuts: &[usize]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut prev = 0;
    for &c in cuts {
        out.push(&input[prev..c]);
        prev = c;
    }
    out.push(&input[prev..]);
    out
}

/// Feed `input` in chunks and compare with the whole-input result. Returns a description of
/// the first mismatch.
fn check_splits(
    input: &str,
    state: State,
    last: Option<&str>,
    whole: &Collect,
    seed: u64,
) -> Option<String> {
    let bounds: Vec<usize> = input.char_indices().map(|(i, _)| i).skip(1).collect();
    let mut splits: Vec<Vec<usize>> = Vec::new();
    if bounds.len() < 64 {
        for &b in &bounds {
            splits.push(vec![b]);
        }
        splits.push(bounds.clone());
    } else {
        let mut rng = Rng(seed | 1);
        for _ in 0..16 {
            let n = 1 + rng.below(8);
            let mut cuts: Vec<usize> = (0..n).map(|_| bounds[rng.below(bounds.len())]).collect();
            cuts.sort_unstable();
            cuts.dedup();
            splits.push(cuts);
        }
    }
    for cuts in splits {
        let chunks = split_at(input, &cuts);
        let got = tokenize(&chunks, state, last);
        if got.toks != whole.toks || got.errors != whole.errors {
            return Some(format!(
                "chunked feed differs (cuts {cuts:?}):\n  whole:   {:?} {:?}\n  chunked: {:?} {:?}",
                whole.toks, whole.errors, got.toks, got.errors
            ));
        }
    }
    None
}

fn run_file(file: &str) {
    let path = tokenizer_dir().join(file);
    let root = json::parse_file(&path);
    let tests = root
        .get("tests")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("{file}: no \"tests\" array"));
    let exp = skip_list();
    let mut report = exp.report(&format!("html5lib tokenizer {file}"));
    let (mut cases, mut code_ok, mut token_ok, mut pos_total, mut pos_ok) = (0, 0, 0, 0, 0);
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;

    for (index, case) in tests.iter().enumerate() {
        let double = case
            .get("doubleEscaped")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let states: Vec<String> = match case.get("initialStates").and_then(Value::as_array) {
            Some(list) => list.iter().filter_map(Value::as_str).collect(),
            None => vec!["Data state".to_string()],
        };
        let last = case.get("lastStartTag").and_then(Value::as_str);
        let input = case.get("input").and_then(|v| text(v, double));
        let expected = case
            .get("output")
            .and_then(Value::as_array)
            .and_then(|o| expected_tokens(o, double));
        let errors: Vec<(String, Option<f64>, Option<f64>)> = case
            .get("errors")
            .and_then(Value::as_array)
            .unwrap_or(&[])
            .iter()
            .map(|e| {
                (
                    e.get("code").and_then(Value::as_str).unwrap_or_default(),
                    e.get("line").and_then(Value::as_f64),
                    e.get("col").and_then(Value::as_f64),
                )
            })
            .collect();

        for state_name in &states {
            let (Some(input), Some(expected)) = (&input, &expected) else {
                report.not_applicable();
                continue;
            };
            let id = format!("{file}#{index}:{state_name}");
            let state =
                state_of(state_name).unwrap_or_else(|| panic!("{id}: unknown state {state_name}"));
            cases += 1;
            let got = tokenize(&[input], state, last.as_deref());

            let mut failure = String::new();
            if got.toks == *expected {
                token_ok += 1;
            } else {
                failure.push_str(&format!(
                    "tokens differ\n  input:    {input:?}\n  expected: {expected:?}\n  got:      {:?}\n",
                    got.toks
                ));
            }
            let got_codes: Vec<&str> = got.errors.iter().map(|(e, _)| e.code()).collect();
            let want_codes: Vec<&str> = errors.iter().map(|(c, _, _)| c.as_str()).collect();
            if got_codes == want_codes {
                code_ok += 1;
            } else {
                failure.push_str(&format!(
                    "error codes differ\n  input:    {input:?}\n  expected: {want_codes:?}\n  got:      {got_codes:?}\n",
                ));
            }
            for ((_, line, col), (_, pos)) in errors.iter().zip(&got.errors) {
                pos_total += 1;
                if *line == Some(f64::from(pos.line)) && *col == Some(f64::from(pos.column)) {
                    pos_ok += 1;
                } else if std::env::var_os("RESINCORE_SHOW_POSITIONS").is_some() {
                    eprintln!(
                        "{id}: {input:?} expected {line:?}:{col:?}, got {}:{}",
                        pos.line, pos.column
                    );
                }
            }
            if !got.attr_order_ok {
                failure.push_str("attribute count does not match the attribute iterator\n");
            }
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if let Some(diff) = check_splits(input, state, last.as_deref(), &got, seed) {
                failure.push_str(&diff);
            }
            report.record(&id, (!failure.is_empty()).then_some(failure));
        }
    }
    eprintln!(
        "html5lib tokenizer {file}: tokens {token_ok}/{cases}, error codes {code_ok}/{cases}, \
         error line/col {pos_ok}/{pos_total} (not gated)"
    );
    report.finish();
}

/// Every name of `entities.json` decodes as the table says, with the rules for a missing `;`
/// in text and in attribute values (phase-1 design §14.3, WP-C).
#[test]
fn every_entity_decodes() {
    let path = resincore_testutil::data_path("crates/resincore-html/data/entities.json");
    let root = json::parse_file(&path);
    let entries = root.as_object().expect("entities.json is an object");
    assert_eq!(entries.len(), 2231);
    for (name, v) in entries {
        let chars = v
            .get("characters")
            .and_then(Value::as_str)
            .expect("characters");
        let legacy = !name.ends_with(';');

        // In text.
        let got = tokenize(&[name], State::Data, None);
        assert_eq!(got.toks, vec![Tok::Chars(chars.clone())], "{name} in text");
        let codes: Vec<&str> = got.errors.iter().map(|(e, _)| e.code()).collect();
        let want: &[&str] = if legacy {
            &["missing-semicolon-after-character-reference"]
        } else {
            &[]
        };
        assert_eq!(codes, want, "{name} errors in text");

        // In an attribute value, at its end.
        let tag = format!("<a b=\"{name}\">");
        let got = tokenize(&[&tag], State::Data, None);
        let attrs: BTreeMap<String, String> = [("b".to_string(), chars.clone())].into();
        assert_eq!(
            got.toks,
            vec![Tok::StartTag("a".into(), attrs, false)],
            "{name} in attribute"
        );

        // Legacy name followed by '=' in an attribute value: not decoded, no error.
        if legacy {
            let tag = format!("<a b=\"{name}=\">");
            let got = tokenize(&[&tag], State::Data, None);
            let attrs: BTreeMap<String, String> = [("b".to_string(), format!("{name}="))].into();
            assert_eq!(
                got.toks,
                vec![Tok::StartTag("a".into(), attrs, false)],
                "{name}= in attribute"
            );
            assert!(got.errors.is_empty(), "{name}= in attribute: no errors");
        }
    }
}

/// Seeded random markup-heavy inputs: feeding in pieces (random splits and one code point at a
/// time) gives the same tokens and errors as feeding the whole input, in every initial state
/// and with processing instructions on and off. A local stand-in for the fuzz target.
#[test]
fn random_inputs_are_split_invariant() {
    #[rustfmt::skip]
    const PIECES: &[&str] = &[
        "<", ">", "/", "!", "?", "-", "--", "[", "]", "]]>", "&", "#", "x", ";", "=", "\"", "'",
        "`", " ", "\t", "\n", "\r", "\r\n", "\0", "a", "B", "z", "1", "9", "f", "amp", "not",
        "notin", "lt", "script", "SCRIPT", "title", "DOCTYPE", "PUBLIC", "system", "[CDATA[",
        "<!--", "-->", "--!>", "</", "&#x", "&#", "é", "ไทย", "\u{80}", "\u{FDD0}", "\u{FFFF}",
        "\u{1FFFF}", "\u{1}", "\u{7F}", "xml", "_", "<?", "?>",
    ];
    const STATES: &[State] = &[
        State::Data,
        State::Rcdata,
        State::Rawtext,
        State::ScriptData,
        State::Plaintext,
        State::CdataSection,
    ];
    let rounds: usize = std::env::var("RESINCORE_RANDOM_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for round in 0..rounds {
        let n = 1 + rng.below(40);
        let input: String = (0..n).map(|_| PIECES[rng.below(PIECES.len())]).collect();
        let state = STATES[round % STATES.len()];
        let pi = round % 2 == 0;
        let run = |chunks: &[&str]| {
            let mut t = Tokenizer::new();
            t.set_processing_instructions(pi);
            t.set_state(state);
            t.set_last_start_tag("script");
            let mut c = Collect {
                attr_order_ok: true,
                ..Collect::default()
            };
            for chunk in chunks {
                t.feed(chunk, &mut c);
            }
            t.finish(&mut c);
            (c.toks, c.errors)
        };
        let whole = run(&[&input]);
        let bounds: Vec<usize> = input.char_indices().map(|(i, _)| i).skip(1).collect();
        let singles = split_at(&input, &bounds);
        assert_eq!(run(&singles), whole, "{input:?} one code point at a time");
        if !bounds.is_empty() {
            let cut = bounds[rng.below(bounds.len())];
            assert_eq!(
                run(&split_at(&input, &[cut])),
                whole,
                "{input:?} split at {cut}"
            );
        }
    }
}

/// Throughput on a synthetic page-like document with a counting sink (phase-1 design §6.3),
/// fed in 64 KiB chunks. Run with
/// `cargo test --release -p resincore-html --test tokenizer throughput -- --ignored --nocapture`;
/// `resincore-bench` measures `tok.mb_s` on the real corpus.
#[test]
#[ignore = "benchmark; run in release"]
fn throughput() {
    struct Count(usize);
    impl TokenSink for Count {
        fn token(&mut self, _: Token<'_>, _: SourcePos) -> SinkResult {
            self.0 += 1;
            SinkResult::Continue
        }
    }
    let block = "<div class=\"article-body\" id=\"main\" data-track='section'>\n  \
        <h2>Section heading &amp; more</h2>\n  \
        <p>The quick brown fox jumps over the lazy dog. Lorem ipsum dolor sit amet, \
        consectetur adipiscing elit, sed do eiusmod tempor <a href=\"/wiki/Example?x=1&amp;y=2\" \
        title=\"Example page\">incididunt</a> ut labore et dolore magna aliqua.</p>\n  \
        <p>ภาษาไทยเป็นภาษาที่มีระดับเสียงของคำแน่นอนหรือวรรณยุกต์เช่นเดียวกับภาษาจีน \
        <b>และ</b> ออกเสียงแยกคำต่อคำ &copy; 2026 &mdash; ข้อความทดสอบ</p>\n  \
        <ul><li><a href=\"#a\">One</a></li><li><a href=\"#b\">Two</a></li><li>Three</li></ul>\n  \
        <img src=\"/img/photo.jpg\" alt=\"A photo\" width=640 height=480>\n  \
        <!-- comment between blocks -->\n  \
        <table><tr><td>1</td><td>2</td><td>3</td></tr></table>\n</div>\n";
    let mut doc = String::from("<!DOCTYPE html><html><head><title>bench</title></head><body>\n");
    while doc.len() < 8 << 20 {
        doc.push_str(block);
    }
    doc.push_str("</body></html>\n");
    let mut chunks = Vec::new();
    let mut rest = doc.as_str();
    while !rest.is_empty() {
        let mut n = rest.len().min(64 * 1024);
        while !rest.is_char_boundary(n) {
            n -= 1;
        }
        let (a, b) = rest.split_at(n);
        chunks.push(a);
        rest = b;
    }

    let mut best = f64::INFINITY;
    let mut tokens = 0;
    for _ in 0..7 {
        let start = std::time::Instant::now();
        let mut t = Tokenizer::new();
        let mut c = Count(0);
        for chunk in &chunks {
            t.feed(chunk, &mut c);
        }
        t.finish(&mut c);
        best = best.min(start.elapsed().as_secs_f64());
        tokens = c.0;
    }
    let mib = doc.len() as f64 / (1024.0 * 1024.0);
    eprintln!(
        "tokenizer throughput: {mib:.1} MiB in {:.2} ms (best of 7) = {:.0} MB/s, {tokens} tokens",
        best * 1000.0,
        mib / best
    );
}
