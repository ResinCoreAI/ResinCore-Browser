//! `GraphemeBreakTest.txt` (Unicode 18.0.0) through the public `grapheme_boundaries`
//! (phase-2 design §6): every case must pass, there is no skip list.
//!
//! The full file is read from `target/data-cache/` when present, the vendored copy otherwise.

use std::path::PathBuf;

use resincore_text::grapheme_boundaries;

fn test_file() -> (PathBuf, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cache =
        manifest.join("../../target/data-cache/unicode-18.0.0/ucd/auxiliary/GraphemeBreakTest.txt");
    let vendored = manifest.join("tests/data/unicode/GraphemeBreakTest.txt");
    for p in [cache, vendored] {
        if let Ok(text) = std::fs::read_to_string(&p) {
            return (p, text);
        }
    }
    panic!("GraphemeBreakTest.txt not found");
}

#[test]
fn grapheme_break_test() {
    let (path, file) = test_file();
    let mut out = Vec::new();
    let mut total = 0;
    let mut failures = Vec::new();
    for line in file.lines() {
        let body = line.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        let mut text = String::new();
        let mut want = Vec::new();
        for tok in body.split_whitespace() {
            match tok {
                "÷" if !text.is_empty() => want.push(text.len() as u32),
                "÷" | "×" => {}
                hex => {
                    let cp = u32::from_str_radix(hex, 16).expect("hex");
                    text.push(char::from_u32(cp).expect("scalar"));
                }
            }
        }
        total += 1;
        grapheme_boundaries(&text, &mut out);
        if out != want {
            failures.push(format!("{body}\n  want {want:?}\n  got  {out:?}"));
        }
    }
    eprintln!(
        "GraphemeBreakTest ({}): {} of {total} pass",
        path.display(),
        total - failures.len()
    );
    assert_eq!(total, 853);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn simple_clusters() {
    let mut out = Vec::new();
    grapheme_boundaries("", &mut out);
    assert!(out.is_empty());
    grapheme_boundaries("a\r\nb", &mut out);
    assert_eq!(out, [1, 3, 4]);
    // Thai: a leading vowel is its own grapheme cluster (it is one Thai cluster with ก).
    grapheme_boundaries("เก่", &mut out);
    assert_eq!(out, [3, 9]);
    // Emoji ZWJ sequence and flag.
    grapheme_boundaries("👩\u{200D}💻🇹🇭", &mut out);
    assert_eq!(out, [11, 19]);
}
