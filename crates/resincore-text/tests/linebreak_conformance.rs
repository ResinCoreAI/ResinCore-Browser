//! `LineBreakTest.txt` (Unicode 18.0.0) through the public `line_breaks` (phase-2 design §6).
//!
//! Run with `line-break: strict` (untailored UAX #14: CJ resolves to NS) and
//! `word-break: normal`. The full file is read from `target/data-cache/` when
//! `cargo xtask fetch-data` has been run, the vendored copy without comments otherwise.
//! Cases that fail on purpose are listed in `linebreak_skip.txt` with the reason.

use std::path::{Path, PathBuf};

use resincore_testutil::expect::Expectations;
use resincore_text::{LineBreakOptions, LineBreakStrictness, WordBreak, line_breaks};

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The test file: cache first, vendored copy second.
pub fn unicode_test_file(name: &str) -> (PathBuf, String) {
    let cache = manifest()
        .join("../../target/data-cache/unicode-18.0.0/ucd/auxiliary")
        .join(name);
    let vendored = manifest().join("tests/data/unicode").join(name);
    for p in [cache, vendored] {
        if let Ok(text) = std::fs::read_to_string(&p) {
            return (p, text);
        }
    }
    panic!("{name} not found");
}

/// One parsed test line: the text, the expected break offsets (after offset 0) and an id.
pub fn parse_line(line: &str) -> Option<(String, Vec<u32>, String)> {
    let body = line.split('#').next()?.trim();
    if body.is_empty() {
        return None;
    }
    let mut text = String::new();
    let mut breaks = Vec::new();
    let mut id = Vec::new();
    for tok in body.split_whitespace() {
        match tok {
            "÷" => {
                if !text.is_empty() {
                    breaks.push(text.len() as u32);
                }
            }
            "×" => {}
            hex => {
                let cp = u32::from_str_radix(hex, 16).ok()?;
                text.push(char::from_u32(cp)?);
                id.push(hex.to_string());
            }
        }
    }
    Some((text, breaks, id.join(" ")))
}

#[test]
fn line_break_test() {
    let (path, file) = unicode_test_file("LineBreakTest.txt");
    let exp =
        Expectations::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/linebreak_skip.txt"));
    let mut report = exp.report(&format!("LineBreakTest ({})", path.display()));
    let opts = LineBreakOptions {
        word_break: WordBreak::Normal,
        line_break: LineBreakStrictness::Strict,
    };
    let mut out = Vec::new();
    let mut total = 0usize;
    let mut failed = 0usize;
    for line in file.lines() {
        let Some((text, want, id)) = parse_line(line) else {
            continue;
        };
        total += 1;
        line_breaks(&text, &opts, &mut out);
        let got: Vec<u32> = out.iter().map(|&(o, _)| o).collect();
        let failure = (got != want).then(|| {
            failed += 1;
            format!("text {id}\n  want {want:?}\n  got  {got:?}\n  line {line}")
        });
        report.record(&id, failure);
    }
    eprintln!(
        "LineBreakTest: {} of {total} pass ({:.3}%)",
        total - failed,
        100.0 * (total - failed) as f64 / total as f64
    );
    assert!((total - failed) * 100 >= total * 99, "below the 99% gate");
    report.finish();
}
